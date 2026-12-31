//! 播放引擎（P1 基线）。
//!
//! 上游把播放状态挂在 `<audio>` 元素上（`stores/player.ts`）：
//! `timeupdate` / `canplay` / `error` / `buffered` 驱动"多源抢答、切源、seek、缓存"。
//! GPUI 版没有 WebView，这些事件必须由 Rust 自己产生 —— 本模块就是替代品。
//!
//! 当前实现基于 rodio（内部 cpal 输出 + symphonia 解码），先把"解码 → 出声 → seek"打通。
//! 后续需要采样级控制（无缝切歌、淡入淡出、EQ、精确 gapless）时，换成裸 cpal + rubato
//! 重采样 + 自己的环形缓冲（架构参考 hummingbird 的 playback/thread）。

use lx_core::{anyhow, Result};
#[cfg(not(target_os = "macos"))]
use rodio::Player;
use rodio::{Decoder, Source};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[cfg(target_os = "macos")]
mod mac_stream;
mod stream;

/// 解码器的输入类型：`BufReader<StreamReader>`，其中 `StreamReader` 既能读本地文件
/// （`play_file` 会把它标成「已经下完」），也能读还在下载中的临时文件（`play_url`）。
/// 用同一个类型是为了让 `Engine`/`mac_stream` 不必泛型化。
pub type FileDecoder = Decoder<BufReader<stream::StreamReader>>;

/// 一首音频的实测格式信息。
#[derive(Debug, Clone)]
pub struct Format {
    pub sample_rate: u32,
    pub channels: u32,
    pub duration: Option<Duration>,
    /// 来源（链接或文件路径），便于日志与排查。
    pub origin: String,
}

pub struct Engine {
    /// macOS 走「解码线程 → 环形缓冲」后端；其他平台仍用 rodio 的 Player。
    #[cfg(target_os = "macos")]
    mac: mac_stream::Backend,
    #[cfg(not(target_os = "macos"))]
    /// 必须持有：drop 之后设备输出关闭，声音就没了。
    _sink: rodio::MixerDeviceSink,
    #[cfg(not(target_os = "macos"))]
    player: Player,
    format: Option<Format>,
    /// 当前播放依赖的临时文件（切歌/停止时删掉，别让 temp 越积越多）。
    temp_file: Option<PathBuf>,
    /// 当前网络播放的后台下载任务取消句柄（切歌时让它尽快退出）。
    stream_cancel: Option<stream::Cancel>,
    /// 待删的旧临时文件。Windows 上 `player.stop()` 只是置个原子位，音频线程要到
    /// 下一次回调才真正丢掉旧 decoder（此时文件句柄才释放）；当场 `remove_file`
    /// 必然失败（ERROR_SHARING_VIOLATION）。所以先挂起，等心跳重试。
    pending_deletes: Vec<PathBuf>,
}

impl Engine {
    pub fn new() -> Result<Self> {
        #[cfg(target_os = "macos")]
        let mac = mac_stream::Backend::new()?;
        #[cfg(not(target_os = "macos"))]
        let (sink, player) = {
            let sink = rodio::DeviceSinkBuilder::open_default_sink()
                .map_err(|e| anyhow!("打开音频输出失败: {e}"))?;
            let player = Player::connect_new(&sink.mixer());
            (sink, player)
        };
        let mut pending_deletes = Vec::new();
        // 清理上次进程遗留的临时文件（进程被杀/崩溃时没来得及删的）。
        // 只删超过 1 小时的，避免误伤同时运行的另一个实例正在用的文件。
        if let Ok(rd) = std::fs::read_dir(std::env::temp_dir()) {
            let now = std::time::SystemTime::now();
            for e in rd.flatten() {
                let name = e.file_name();
                let name = name.to_string_lossy();
                if !name.starts_with("lx-audio-") || !name.ends_with(".part") {
                    continue;
                }
                let stale = e
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| now.duration_since(t).ok())
                    .is_some_and(|d| d > Duration::from_secs(3600));
                if stale {
                    pending_deletes.push(e.path());
                }
            }
        }
        let mut me = Self {
            #[cfg(target_os = "macos")]
            mac,
            #[cfg(not(target_os = "macos"))]
            _sink: sink,
            #[cfg(not(target_os = "macos"))]
            player,
            format: None,
            temp_file: None,
            stream_cancel: None,
            pending_deletes,
        };
        me.cleanup_pending();
        Ok(me)
    }

    /// 重试删除待删的临时文件（句柄释放后就能删掉）。
    pub fn cleanup_pending(&mut self) {
        self.pending_deletes.retain(|p| match std::fs::remove_file(p) {
            Ok(()) => false,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(_) => true, // 还被占用，下个心跳再试
        });
    }

    /// 播放本地文件。
    ///
    /// `StreamReader` 也能读本地文件（`Stream::complete` 把「已下载字节数」直接设成文件长度，
    /// 读/seek 都不阻塞），好处是 `FileDecoder` 类型不必泛型化。
    pub fn play_file(&mut self, path: &Path) -> Result<Format> {
        let len = std::fs::metadata(path).map_err(|e| anyhow!("打开音频失败: {e}"))?.len();
        let stream = stream::Stream::complete(len);
        let reader = stream::StreamReader::open(path, stream)
            .map_err(|e| anyhow!("打开音频失败: {e}"))?;
        let decoder = Decoder::builder()
            .with_data(BufReader::new(reader))
            .with_byte_len(len)
            .with_seekable(true)
            .with_gapless(true)
            .build()
            .map_err(|e| anyhow!("解码器初始化失败: {e}"))?;
        let fmt = snapshot(&decoder, path.display().to_string());
        self.start(decoder, fmt.clone())?;
        self.cancel_stream();
        self.set_temp_file(PathBuf::new());
        self.format = Some(fmt.clone());
        Ok(fmt)
    }

    /// 播放网络音频：**边下边播**（预读 `stream::PREFETCH` 就起播，不整段等完）。
    ///
    /// 以前是「整首下载完 → 才开始解码」：一首 30~60MB 的 flac 或慢源要干等好几秒。
    /// 现在下载任务只负责往 `.part` 写字节并 `advance()` 通知，`StreamReader` 读到还没下到的
    /// 位置就等 —— 峰值内存仍与歌长短无关，但起播只要「够解码器读完容器头」。
    ///
    /// `total` 不等时用响应头的 `Content-Length`（没有则 `Some` 拿不到），`byte_len` 传它
    /// 是为了让 MP3（靠 `estimate_num_mpeg_frames` 需要 `byte_len`）也能出时长；
    /// 拿不到就退回 `is_seekable = false`（不可 seek，但能播）。
    pub async fn play_url(&mut self, url: &str) -> Result<Format> {
        self.play_stream(url, stream::Stream::default(), None).await
    }

    async fn play_stream(&mut self, url: &str, stream: stream::Stream, prepared: Option<lx_core::http::AudioStart>) -> Result<Format> {
        use std::io::Write;
        let started = std::time::Instant::now();
        self.cancel_stream();
        let (resp, first, total_len) = match prepared {
            Some(start) => (start.response, start.first, start.length),
            None => {
                let resp = open_audio(url, &stream).await?;
                let length = resp.content_length();
                (resp, Vec::new(), length)
            }
        };
        if !resp.status().is_success() {
            return Err(anyhow!("下载失败: HTTP {}", resp.status()));
        }

        stream.set_total(total_len);
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let tmp = cache_path(&format!(
            "{}-{}-{}",
            std::process::id(),
            lx_core::util::now_ms(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        let _ = std::fs::remove_file(&tmp);
        let mut file = std::fs::File::create(&tmp).map_err(|e| anyhow!("创建临时文件失败: {e}"))?;

        // 下载任务：边收边写，每块 `advance()`。阻塞写文件放到 spawn_blocking 之外
        // 不值得：单块 8~32KB，页缓存写几乎不花时间，直接同步写即可。
        let s = stream.clone();
        let tmp_for_dl = tmp.clone();
        let dl = tokio::spawn(async move {
            let mut written = first.len() as u64;
            if !first.is_empty() {
                if let Err(e) = file.write_all(&first) {
                    let msg = format!("写入首包失败: {e}");
                    s.fail(msg.clone());
                    drop(file);
                    let _ = std::fs::remove_file(&tmp_for_dl);
                    return Some(msg);
                }
                s.advance(written);
            }
            drop(first);
            let mut resp = resp;
            let mut err: Option<String> = None;
            loop {
                let next = tokio::select! {
                    biased;
                    _ = s.cancelled() => break,
                    result = tokio::time::timeout(Duration::from_secs(25), resp.chunk()) => result,
                };
                let Ok(next) = next else {
                    err = Some("音频连续 25 秒未收到数据".into());
                    break;
                };
                let chunk = match next {
                    Ok(Some(c)) => c,
                    Ok(None) => break,
                    Err(e) => {
                        err = Some(format!("读取响应失败: {e}"));
                        break;
                    }
                };
                written += chunk.len() as u64;
                if let Err(e) = file.write_all(&chunk) {
                    err = Some(format!("写临时文件失败: {e}"));
                    break;
                }
                if !s.advance(written) {
                    break; // 被取消（切歌）
                }
            }
            if let Err(e) = file.flush() {
                err = Some(format!("刷新临时文件失败: {e}"));
            }
            drop(file);
            match &err {
                Some(e) => s.fail(e.clone()),
                None => s.finish(),
            }
            if s.is_cancelled() {
                let _ = std::fs::remove_file(&tmp_for_dl);
                return err;
            }
            let elapsed = started.elapsed().max(Duration::from_millis(1));
            println!(
                "  下载 {} KB，耗时 {:.0} ms（{:.0} KB/s）",
                written / 1024,
                elapsed.as_millis(),
                (written as f64 / 1024.0) / elapsed.as_secs_f64()
            );
            err
        });

        // 等第一段数据（容器头）落盘就起播 —— 这是「边下边播」的关键等待点。
        let wait = stream.clone();
        let tmp_probe = tmp.clone();
        let need_all = tokio::task::spawn_blocking(move || {
            wait.wait_ready(stream::PREFETCH, Duration::from_secs(20)).map(|()| {
                // m4a：moov 在文件尾时（非 fragmented）必须等全下完才不管解码器怎么 seek。
                // 前「预读量」里没有 moov 就只能先等到下载结束，否则解码器会阻塞在 seek 上。
                needs_tail(&tmp_probe)
            })
        })
        .await
        .unwrap_or_else(|e| Err(format!("等待下载失败: {e}")));
        let need_all = match need_all {
            Ok(v) => v,
            Err(e) => {
                stream.cancel_handle().cancel();
                let _ = dl.await;
                let _ = std::fs::remove_file(&tmp);
                return Err(anyhow!("{e}"));
            }
        };
        if need_all {
            let wait = stream.clone();
            let done = tokio::task::spawn_blocking(move || {
                wait.wait_finished(Duration::from_secs(180))
            })
            .await
            .unwrap_or_else(|e| Err(format!("等待下载失败: {e}")));
            if let Err(e) = done {
                stream.cancel_handle().cancel();
                let _ = dl.await;
                let _ = std::fs::remove_file(&tmp);
                return Err(anyhow!("{e}"));
            }
            if std::env::var_os("LX_DEBUG_AUDIO").is_some() {
                println!("  [stream] m4a：moov 在文件尾，等全下完再起播");
            }
        }

        let reader = match stream::StreamReader::open(&tmp, stream.clone()) {
            Ok(r) => r,
            Err(e) => {
                stream.cancel_handle().cancel();
                let _ = std::fs::remove_file(&tmp);
                return Err(anyhow!("打开临时文件失败: {e}"));
            }
        };
        // 解码器初始化要读完容器头（symphonia 拉模型）；如果容器索引在文件尾
        // （moov 在后的 m4a），这里会阻塞到下载完 —— 放 spawn_blocking，别占住异步工作线程。
        let url_s = brief(url);
        let built = tokio::task::spawn_blocking(move || {
            let mut builder = Decoder::builder()
                .with_data(BufReader::new(reader))
                .with_seekable(true)
                .with_gapless(true);
            if let Some(n) = total_len {
                builder = builder.with_byte_len(n);
            }
            builder.build().map(|d| {
                let fmt = snapshot(&d, url_s);
                (d, fmt)
            })
        })
        .await
        .unwrap_or_else(|e| Err(rodio::decoder::DecoderError::IoError(format!("task: {e}"))));
        let (decoder, fmt) = match built {
            Ok(v) => v,
            Err(e) => {
                stream.cancel_handle().cancel();
                let _ = dl.await;
                let _ = std::fs::remove_file(&tmp);
                return Err(anyhow!("解码器初始化失败: {e}"));
            }
        };
        if stream.is_cancelled() {
            drop(decoder);
            let _ = dl.await;
            let _ = std::fs::remove_file(&tmp);
            return Err(anyhow!("已取消"));
        }
        self.start(decoder, fmt.clone())?;
        self.set_stream(stream.cancel_handle());
        self.set_temp_file(tmp);
        self.format = Some(fmt.clone());
        if std::env::var_os("LX_DEBUG_AUDIO").is_some() {
            println!("[stream] decoder_ready_ms={} received={} total={:?} wait_tail={}",
                started.elapsed().as_millis(), stream.written(), total_len, need_all);
        }
        Ok(fmt)
    }

    /// 记下「当前下载任务的取消句柄」，切歌时用来让后台任务尽快退出。
    fn set_stream(&mut self, c: stream::Cancel) {
        self.cancel_stream();
        self.stream_cancel = Some(c);
    }

    /// 克隆当前流的取消句柄。
    pub fn take_stream_cancel(&mut self) -> Option<stream::Cancel> {
        self.stream_cancel.clone()
    }

    fn cancel_stream(&mut self) {
        if let Some(c) = self.stream_cancel.take() {
            c.cancel();
        }
    }

    fn start(&mut self, decoder: FileDecoder, fmt: Format) -> Result<()> {
        // 换歌时旧临时文件要等音频线程丢掉旧 decoder 后才能删：
        // 先挂起，由心跳（`cleanup_pending`）重试，避免 Windows 上静默失败导致
        // `%TEMP%\lx-audio-*.part` 越积越多（实测堆积 300+ MB）。
        if let Some(old) = self.temp_file.take() {
            self.pending_deletes.push(old);
        }
        self.cleanup_pending();
        #[cfg(target_os = "macos")]
        {
            self.mac.play(decoder, fmt.duration);
        }
        #[cfg(not(target_os = "macos"))]
        {
            self.player.stop();
            self.player.append(decoder);
            self.player.play();
        }
        Ok(())
    }

    /// 记下当前播放依赖的临时文件（切歌/停止时统一删）。
    fn set_temp_file(&mut self, p: PathBuf) {
        self.temp_file = Some(p);
    }

    pub fn pause(&self) {
        #[cfg(target_os = "macos")]
        self.mac.pause();
        #[cfg(not(target_os = "macos"))]
        self.player.pause();
    }

    pub fn resume(&self) {
        #[cfg(target_os = "macos")]
        self.mac.resume();
        #[cfg(not(target_os = "macos"))]
        self.player.play();
    }

    pub fn is_paused(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.mac.is_paused()
        }
        #[cfg(not(target_os = "macos"))]
        {
            self.player.is_paused()
        }
    }

    pub fn seek(&self, to: Duration) -> Result<()> {
        #[cfg(target_os = "macos")]
        {
            self.mac.seek(to)
        }
        #[cfg(not(target_os = "macos"))]
        {
            self.player.try_seek(to).map_err(|e| anyhow!("seek 失败: {e}"))
        }
    }

    pub fn set_volume(&self, v: f32) {
        let v = v.clamp(0.0, 1.0);
        #[cfg(target_os = "macos")]
        self.mac.set_volume(v);
        #[cfg(not(target_os = "macos"))]
        self.player.set_volume(v);
    }

    pub fn position(&self) -> Duration {
        #[cfg(target_os = "macos")]
        {
            self.mac.position()
        }
        #[cfg(not(target_os = "macos"))]
        {
            self.player.get_pos()
        }
    }

    /// 诊断：macOS 后端的欠载样本累计数（其他平台恒为 0）。
    pub fn underruns(&self) -> u64 {
        #[cfg(target_os = "macos")]
        {
            self.mac.underruns()
        }
        #[cfg(not(target_os = "macos"))]
        {
            0
        }
    }

    pub fn duration(&self) -> Option<Duration> {
        self.format.as_ref().and_then(|f| f.duration)
    }

    pub fn format(&self) -> Option<&Format> {
        self.format.as_ref()
    }

    pub fn is_empty(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.mac.is_empty()
        }
        #[cfg(not(target_os = "macos"))]
        {
            self.player.empty()
        }
    }
}

fn snapshot(decoder: &Decoder<impl std::io::Read + std::io::Seek + Send + 'static>, origin: String) -> Format {
    Format {
        sample_rate: decoder.sample_rate().get(),
        channels: decoder.channels().get() as u32,
        duration: Source::total_duration(decoder),
        origin,
    }
}

fn brief(s: &str) -> String {
    if s.chars().count() <= 120 {
        s.to_string()
    } else {
        s.chars().take(120).collect::<String>() + "…"
    }
}

/// 这个容器是不是必须读到文件尾才能解码（moov 在后面的 m4a）。
///
/// symphonia 的 isomp4 demuxer 要解析完 moov 才能建 track index：如果 moov 写在文件尾
/// （非 fragmented 的 iTunes 导出），流式读取时 decoder 必须等到文件尾。
/// 前 `PREFETCH` 字节里已经出现 `moov` 就不用等（B 站 / fMP4 多为这种）。
fn needs_tail(path: &Path) -> bool {
    let mut f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(_) => return false,
    };
    use std::io::Read as _;
    let mut head = vec![0u8; stream::PREFETCH as usize];
    let n = f.read(&mut head).unwrap_or(0);
    let b = &head[..n];
    // 不是 mp4 就不用管。
    if !(b.len() >= 12 && &b[4..8] == b"ftyp") {
        return false;
    }
    // 在前 64KB 里找 `moov`（atom type 出现在 size+type 的 4..8）。
    !b.windows(4).any(|w| w == b"moov")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_before_download_finishes() {
        // Ten seconds of stereo PCM, with only the initial buffer available.
        let size = 44100u32 * 4 * 10;
        let mut wav = b"RIFF".to_vec();
        wav.extend((size + 36).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend([1, 0, 2, 0]);
        wav.extend(44100u32.to_le_bytes());
        wav.extend(176400u32.to_le_bytes());
        wav.extend([4, 0, 16, 0]);
        wav.extend(b"data");
        wav.extend(size.to_le_bytes());
        wav.resize(stream::PREFETCH as usize, 0);

        let path = std::env::temp_dir().join(format!("lx-prefix-{}.wav", std::process::id()));
        std::fs::write(&path, &wav).unwrap();
        let stream = stream::Stream::default();
        let total = u64::from(size) + 44;
        stream.set_total(Some(total));
        stream.advance(stream::PREFETCH);
        let reader = stream::StreamReader::open(&path, stream.clone()).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let mut decoder = Decoder::builder()
                .with_data(BufReader::new(reader))
                .with_seekable(true)
                .with_gapless(true)
                .with_byte_len(total)
                .build()
                .unwrap();
            let _ = tx.send(decoder.next());
        });
        let sample = rx.recv_timeout(Duration::from_secs(3));
        stream.cancel_handle().cancel();
        let _ = worker.join();
        let _ = std::fs::remove_file(path);
        assert_eq!(sample.unwrap(), Some(0.0));
    }

    #[test]
    fn detects_moov_at_tail_mp4() {
        let dir = std::env::temp_dir().join(format!("lx-needtail-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // ftyp 开头、没有 moov：要等文件尾。
        let a = dir.join("tail.m4a");
        let mut v = vec![0u8; 64];
        v[4..8].copy_from_slice(b"ftyp");
        std::fs::write(&a, &v).unwrap();
        assert!(needs_tail(&a));
        // ftyp + moov 在同一段：可以流式。
        let bb = dir.join("head.m4a");
        let mut v2 = vec![0u8; 64];
        v2[4..8].copy_from_slice(b"ftyp");
        v2[24..28].copy_from_slice(b"moov");
        std::fs::write(&bb, &v2).unwrap();
        assert!(!needs_tail(&bb));
        // mp3：与 mp4 无关。
        let c = dir.join("a.mp3");
        std::fs::write(&c, b"ID3\x04\x00\x00\x00").unwrap();
        assert!(!needs_tail(&c));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// 覆盖公共客户端的 20 秒整包超时。响应头和连续无数据分别限时。
use lx_core::http::audio_request;

async fn open_audio(url: &str, stream: &stream::Stream) -> Result<reqwest::Response> {
    let request = audio_request(url).send();
    tokio::select! {
        biased;
        _ = stream.cancelled() => Err(anyhow!("已取消")),
        result = tokio::time::timeout(Duration::from_secs(20), request) => {
            result.map_err(|_| anyhow!("等待音频响应超时"))?
                .map_err(|e| anyhow!("下载失败: {e}"))
        }
    }
}

/// 下载到临时文件的路径（正式版会由 lx-service 的音频缓存承担）。
pub fn cache_path(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("lx-audio-{tag}.part"))
}

// ---------------------------------------------------------------------------
// 播放线程：UI 只跟通道和原子量打交道，音频设备与解码器都活在这条线程里。
// ---------------------------------------------------------------------------

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

/// 播放线程回传给 UI 的事件。上游里这些来自 `<audio>` 的
/// `playing` / `ended` / `error` 事件，GPUI 版必须自己造。
#[derive(Debug, Clone)]
pub enum Event {
    Started,
    Ended,
    Failed(String),
}

pub enum Cmd {
    Play { url: String, title: String, start: Option<Box<lx_core::http::AudioStart>> },
    PlayFile { path: std::path::PathBuf, title: String },
    Pause,
    Resume,
    Seek(u64),
    Volume(f32),
    Stop,
}

/// UI 侧可读的播放状态（无锁读，避免每帧加锁）。
#[derive(Default)]
pub struct Shared {
    pub pos_ms: AtomicU64,
    pub dur_ms: AtomicU64,
    /// 是否处于“正在出声”的状态（暂停或加载中为 false）。
    pub playing: AtomicBool,
    pub loading: AtomicBool,
    /// 音量（f32 的 bits），默认 1.0。
    volume_bits: AtomicU32,
    title: Mutex<String>,
    error: Mutex<Option<String>>,
}

impl Shared {
    pub fn pos(&self) -> Duration {
        Duration::from_millis(self.pos_ms.load(Ordering::Relaxed))
    }
    pub fn duration(&self) -> Option<Duration> {
        let ms = self.dur_ms.load(Ordering::Relaxed);
        (ms > 0).then(|| Duration::from_millis(ms))
    }
    pub fn progress(&self) -> f32 {
        let d = self.dur_ms.load(Ordering::Relaxed);
        if d == 0 {
            return 0.0;
        }
        (self.pos_ms.load(Ordering::Relaxed) as f32 / d as f32).clamp(0.0, 1.0)
    }
    pub fn volume(&self) -> f32 {
        f32::from_bits(self.volume_bits.load(Ordering::Relaxed))
    }

    pub fn title(&self) -> String {
        self.title.lock().unwrap().clone()
    }
    pub fn error(&self) -> Option<String> {
        self.error.lock().unwrap().clone()
    }
    fn set_error(&self, e: Option<String>) {
        *self.error.lock().unwrap() = e;
    }
    fn set_title(&self, t: &str) {
        *self.title.lock().unwrap() = t.to_string();
    }
}

/// 播放器句柄。所有操作都是非阻塞消息，不会卡 UI 帧。
pub struct PlayerHandle {
    tx: mpsc::UnboundedSender<(Cmd, Option<stream::Stream>)>,
    events: Arc<Mutex<mpsc::UnboundedReceiver<(stream::Stream, Event)>>>,
    pub shared: Arc<Shared>,
    /// 在命令入队前登记，连接、预读、解码以及已排队的旧请求均可取消。
    latest: Arc<Mutex<stream::Stream>>,
}

impl Clone for PlayerHandle {
    fn clone(&self) -> Self {
        Self {
            tx: self.tx.clone(),
            events: Arc::clone(&self.events),
            shared: Arc::clone(&self.shared),
            latest: Arc::clone(&self.latest),
        }
    }
}

impl PlayerHandle {
    /// 打开音频设备并起一条播放任务；设备打开失败会记录在 `shared.error()`。
    pub fn spawn() -> Result<Self> {
        let handle = tokio::runtime::Handle::try_current()
            .map_err(|_| anyhow!("PlayerHandle::spawn 必须在 tokio 运行时里调用"))?;
        let (tx, rx) = mpsc::unbounded_channel::<(Cmd, Option<stream::Stream>)>();
        let (ev_tx, ev_rx) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared::default());
        shared.volume_bits.store(1.0_f32.to_bits(), Ordering::Relaxed);
        let state = Arc::clone(&shared);
        let latest = Arc::new(Mutex::new(stream::Stream::default()));
        let mut current = latest.lock().unwrap().clone();

        handle.spawn(async move {
            let mut engine = match Engine::new() {
                Ok(e) => e,
                Err(e) => {
                    state.set_error(Some(format!("{e:#}")));
                    return;
                }
            };
            let mut ticker = tokio::time::interval(Duration::from_millis(200));
            let mut rx = rx;
            let mut ended = false;
            loop {
                tokio::select! {
                    cmd = rx.recv() => {
                        let Some((cmd, request)) = cmd else { break };
                        if let Some(request) = request {
                            if request.is_cancelled() {
                                continue;
                            }
                            current = request;
                        }
                        match cmd {
                            Cmd::PlayFile { path, title } => {
                                state.set_error(None);
                                state.set_title(&title);
                                state.loading.store(true, Ordering::Relaxed);
                                state.playing.store(false, Ordering::Relaxed);
                                match engine.play_file(&path) {
                                    Ok(f) => {
                                        state.dur_ms.store(
                                            f.duration.map(|d| d.as_millis() as u64).unwrap_or(0),
                                            Ordering::Relaxed,
                                        );
                                        state.pos_ms.store(0, Ordering::Relaxed);
                                        state.playing.store(true, Ordering::Relaxed);
                                        ended = false;
                                        let _ = ev_tx.send((current.clone(), Event::Started));
                                    }
                                    Err(e) => {
                                        let msg = format!("{e:#}");
                                        state.set_error(Some(msg.clone()));
                                        let _ = ev_tx.send((current.clone(), Event::Failed(msg)));
                                    }
                                }
                                state.loading.store(false, Ordering::Relaxed);
                            }
                            Cmd::Play { url, title, start } => {
                                state.set_error(None);
                                state.set_title(&title);
                                state.loading.store(true, Ordering::Relaxed);
                                state.playing.store(false, Ordering::Relaxed);
                                let result = engine.play_stream(&url, current.clone(), start.map(|s| *s)).await;
                                match result {
                                    Ok(f) => {
                                        state.dur_ms.store(
                                            f.duration.map(|d| d.as_millis() as u64).unwrap_or(0),
                                            Ordering::Relaxed,
                                        );
                                        state.pos_ms.store(0, Ordering::Relaxed);
                                        state.playing.store(true, Ordering::Relaxed);
                                        ended = false;
                                        let _ = ev_tx.send((current.clone(), Event::Started));
                                    }
                                    Err(e) => {
                                        let msg = format!("{e:#}");
                                        state.set_error(Some(msg.clone()));
                                        let _ = ev_tx.send((current.clone(), Event::Failed(msg)));
                                    }
                                }
                                state.loading.store(false, Ordering::Relaxed);
                            }
                            Cmd::Pause => {
                                engine.pause();
                                state.playing.store(false, Ordering::Relaxed);
                            }
                            Cmd::Resume => {
                                engine.resume();
                                state.playing.store(true, Ordering::Relaxed);
                            }
                            Cmd::Seek(ms) => {
                                let _ = engine.seek(Duration::from_millis(ms));
                            }
                            Cmd::Volume(v) => {
                                let v = v.clamp(0.0, 1.0);
                                engine.set_volume(v);
                                state.volume_bits.store(v.to_bits(), Ordering::Relaxed);
                            }
                            Cmd::Stop => {
                                engine.pause();
                                state.playing.store(false, Ordering::Relaxed);
                                state.pos_ms.store(0, Ordering::Relaxed);
                            }
                        }
                    }
                    _ = ticker.tick() => {
                        engine.cleanup_pending();
                        state.pos_ms.store(engine.position().as_millis() as u64, Ordering::Relaxed);
                        if let Some(d) = engine.duration() {
                            state.dur_ms.store(d.as_millis() as u64, Ordering::Relaxed);
                        }
                        if std::env::var_os("LX_DEBUG_AUDIO").is_some() {
                            let pos = engine.position().as_millis() as u64;
                            if pos % 2000 < 210 {
                                println!(
                                    "[audio] pos={pos}ms dur={:?} playing={} empty={} underruns={}",
                                    engine.duration().map(|d| d.as_millis()),
                                    state.playing.load(Ordering::Relaxed),
                                    engine.is_empty(),
                                    engine.underruns()
                                );
                            }
                        }
                        if state.playing.load(Ordering::Relaxed) && engine.is_empty() {
                            // 播完了：这是替代 `<audio>` ended 事件的唯一信号源。
                            state.playing.store(false, Ordering::Relaxed);
                            if !ended {
                                ended = true;
                                let event = match current.failure() {
                                    Some(msg) => {
                                        state.set_error(Some(msg.clone()));
                                        Event::Failed(msg)
                                    }
                                    None => Event::Ended,
                                };
                                let _ = ev_tx.send((current.clone(), event));
                            }
                        }
                    }
                }
            }
        });

        Ok(Self { tx, events: Arc::new(Mutex::new(ev_rx)), shared, latest })
    }

    /// 取出一个待处理事件（无事件时返回 None）。UI 每次重绘前调用即可。
    pub fn next_event(&self) -> Option<Event> {
        let mut events = self.events.lock().unwrap();
        while let Ok((request, event)) = events.try_recv() {
            if request.same_request(&self.latest.lock().unwrap()) {
                return Some(event);
            }
        }
        None
    }

    fn replace_track(&self, cmd: Cmd) {
        let mut latest = self.latest.lock().unwrap();
        latest.cancel_handle().cancel();
        *latest = stream::Stream::default();
        let _ = self.tx.send((cmd, Some(latest.clone())));
    }

    /// UI 选定新曲但仍在等待链接时就让旧请求失效。
    pub fn cancel_for_switch(&self) {
        self.replace_track(Cmd::Stop);
    }

    pub fn play_file(&self, path: impl Into<std::path::PathBuf>, title: impl Into<String>) {
        self.replace_track(Cmd::PlayFile { path: path.into(), title: title.into() });
    }
    pub fn play(&self, url: impl Into<String>, title: impl Into<String>) {
        self.play_prepared(url.into(), title.into(), None);
    }

    pub fn play_prepared(&self, url: String, title: String, start: Option<lx_core::http::AudioStart>) {
        self.replace_track(Cmd::Play { url, title, start: start.map(Box::new) });
    }

    pub fn pause(&self) {
        let _ = self.tx.send((Cmd::Pause, None));
    }
    pub fn resume(&self) {
        let _ = self.tx.send((Cmd::Resume, None));
    }
    pub fn toggle(&self) {
        if self.shared.playing.load(Ordering::Relaxed) {
            self.pause();
        } else {
            self.resume();
        }
    }
    pub fn set_volume(&self, v: f32) {
        let _ = self.tx.send((Cmd::Volume(v), None));
    }
    pub fn seek(&self, ms: u64) {
        let _ = self.tx.send((Cmd::Seek(ms), None));
    }
}

#[cfg(test)]
mod playback_tests {
    use super::*;

    #[tokio::test]
    async fn replacing_track_cancels_queued_and_pending_requests_and_filters_events() {
        let (tx, mut commands) = mpsc::unbounded_channel();
        let (events, rx) = mpsc::unbounded_channel();
        let player = PlayerHandle {
            tx,
            events: Arc::new(Mutex::new(rx)),
            shared: Arc::default(),
            latest: Arc::default(),
        };
        player.play("a", "a");
        let a = commands.try_recv().unwrap().1.unwrap();
        let pending = tokio::spawn({
            let a = a.clone();
            async move { a.cancelled().await }
        });
        tokio::task::yield_now().await;
        player.play("b", "b");
        player.play_file("c.wav", "c");
        let b = commands.try_recv().unwrap().1.unwrap();
        let c = commands.try_recv().unwrap().1.unwrap();
        tokio::time::timeout(Duration::from_secs(1), pending).await.unwrap().unwrap();
        assert!(a.is_cancelled() && b.is_cancelled() && !c.is_cancelled());
        assert!(open_audio("invalid", &b).await.unwrap_err().to_string().contains("取消"));
        events.send((a, Event::Failed("stale".into()))).unwrap();
        events.send((b, Event::Ended)).unwrap();
        events.send((c, Event::Started)).unwrap();
        assert!(matches!(player.next_event(), Some(Event::Started)));
        assert!(player.next_event().is_none());
    }

    #[test]
    fn streaming_overrides_short_api_deadline() {
        let request = audio_request("http://localhost/audio").build().unwrap();
        assert_eq!(request.timeout().copied(), Some(Duration::from_secs(300)));
    }

    #[test]
    fn cancel_interrupts_prefetch_and_tail_wait() {
        let stream = stream::Stream::default();
        let cancel = stream.cancel_handle();
        let reader = std::thread::spawn(move || {
            let timeout = Duration::from_secs(5);
            assert_eq!(stream.wait_ready(65536, timeout).unwrap_err(), "已取消");
            assert_eq!(stream.wait_finished(timeout).unwrap_err(), "已取消");
        });
        cancel.cancel();
        reader.join().unwrap();
    }
}
