//! macOS 音频后端：把**解码搬出实时线程**，实时回调只搬环形缓冲。
//!
//! 背景：rodio 默认把 `Decoder` 直接挂在 cpal 的输出回调上 —— 在 macOS 那就是
//! CoreAudio 的实时线程（`com.apple.audio.IOThread.client`）。每次回调都要
//! **现场解码**样本，只要 symphonia 某一次慢了一点（CPU 被别的线程抢走、
//! 文件页缓存抖动……），缺省约 50ms 的缓冲区就填不满 → 欠载 → 听感就是
//! 「一顿一顿」的爆音。`sample` 采样里能直接看到解码帧落在
//! `HALC_ProxyIOContext::IOWorkLoop` 的调用栈里。
//!
//! 这里改成经典的两段式：
//! - **解码线程**：`Decoder` → `UniformSourceIterator`（重采样/声道对齐到
//!   设备格式）→ 无锁环形缓冲（rtrb）。这条线程可以随便被抢占/睡。
//! - **实时回调**：只 `pop` 样本（一次 Relaxed 原子读 + 一次无锁 pop，微秒级），
//!   缓冲暂时空了就补静音，绝不阻塞、绝不分配。
//!
//! 每个样本带一个「代数」标签（`gen: u32`）。seek / 切歌时代数 +1，实时线程
//! 遇到代数不匹配的样本直接丢弃 —— 这样解码线程来不及停手、把旧位置解出的
//! 样本又推进环里也不会串音（不需要实时线程去"清空"环，清空必然有竞态）。

use lx_core::{anyhow, Result};
use rodio::source::UniformSourceIterator;
use rodio::{ChannelCount, MixerDeviceSink, SampleRate, Source};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

/// 解码器类型（`Decoder` 内部包了一层 `BufReader<StreamReader>`）。
/// 与 `lx_audio::FileDecoder` 同型（`StreamReader` 能读本地文件也能读下载中的临时文件）。
pub type FileDecoder = crate::FileDecoder;

/// 环形缓冲里的一个样本：值 + 代数标签。
/// `gen` 用 u32 而不是 u64 —— 每样本省 4 字节，回绕在 42 亿次 seek 之后才可能发生。
#[derive(Clone, Copy)]
struct Tagged {
    value: f32,
    gen: u32,
}

/// 环形缓冲容量（样本数，按设备通道交错）。
/// 2^17 @48k 立体声 ≈ 1.4 秒；每条 8 字节 → 1 MB。
const RING_SAMPLES: usize = 1 << 17;

struct Shared {
    paused: AtomicBool,
    /// 音量，f32 的 bits。
    volume: AtomicU32,
    /// 已播放帧数（按设备采样率）。
    pos_frames: AtomicU64,
    /// 总时长（毫秒），0 = 未知。
    dur_ms: AtomicU64,
    /// 解码线程读到了 EOF。
    eos: AtomicBool,
    /// 这一首还"在播"（`play()` 置 true）。
    active: AtomicBool,
    /// 一首播完了（eos 且环形缓冲排空）。
    finished: AtomicBool,
    /// 当前代数：seek / 切歌时 +1。决定哪些样本还算数。
    gen: AtomicU32,
    /// seek 目标（帧）。
    seek_target: AtomicU64,
    /// 欠载样本数（诊断用，`LX_DEBUG_AUDIO` 打印）。
    underruns: AtomicU64,
}

enum Cmd {
    Play(FileDecoder, u32),
    Wake,
    Stop,
}

pub struct Backend {
    _sink: MixerDeviceSink,
    tx: mpsc::Sender<Cmd>,
    shared: Arc<Shared>,
    sample_rate: u32,
    _handle: Option<std::thread::JoinHandle<()>>,
}

impl Backend {
    pub fn new() -> Result<Self> {
        let sink = rodio::DeviceSinkBuilder::open_default_sink()
            .map_err(|e| anyhow!("打开音频输出失败: {e}"))?;
        let channel_count = sink.config().channel_count();
        let sample_rate = sink.config().sample_rate();

        let shared = Arc::new(Shared {
            paused: AtomicBool::new(false),
            volume: AtomicU32::new(1.0f32.to_bits()),
            pos_frames: AtomicU64::new(0),
            dur_ms: AtomicU64::new(0),
            eos: AtomicBool::new(false),
            active: AtomicBool::new(false),
            finished: AtomicBool::new(true),
            gen: AtomicU32::new(0),
            seek_target: AtomicU64::new(0),
            underruns: AtomicU64::new(0),
        });

        let (producer, consumer) = rtrb::RingBuffer::<Tagged>::new(RING_SAMPLES);
        let (tx, rx) = mpsc::channel::<Cmd>();

        // 永久注册到 mixer：`next()` 永远返回 Some（空的时候补静音），
        // 这样 rodio 的 Mixer 不会把它从 current_sources 里摘掉。
        let ring = RingSource {
            consumer,
            shared: Arc::clone(&shared),
            channels: channel_count,
            sample_rate,
            sample_in_frame: 0,
        };
        sink.mixer().add(ring);

        let shared2 = Arc::clone(&shared);
        let handle = std::thread::Builder::new()
            .name("lx-audio-decode".into())
            .spawn(move || decode_thread(rx, producer, shared2, channel_count, sample_rate))
            .map_err(|e| anyhow!("启动解码线程失败: {e}"))?;

        Ok(Self {
            _sink: sink,
            tx,
            shared,
            sample_rate: sample_rate.get(),
            _handle: Some(handle),
        })
    }

    pub fn play(&mut self, decoder: FileDecoder, dur: Option<Duration>) {
        self.shared.paused.store(false, Ordering::Relaxed);
        self.shared.eos.store(false, Ordering::Relaxed);
        self.shared.finished.store(false, Ordering::Relaxed);
        self.shared.active.store(true, Ordering::Relaxed);
        self.shared.pos_frames.store(0, Ordering::Relaxed);
        self.shared.dur_ms.store(
            dur.map(|d| d.as_millis() as u64).unwrap_or(0),
            Ordering::Relaxed,
        );
        self.shared.seek_target.store(0, Ordering::Relaxed);
        // 代数 +1：上一首残留在环里的样本会被实时线程按代数丢弃。
        let generation = self.shared.gen.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        let _ = self.tx.send(Cmd::Play(decoder, generation));
    }

    pub fn pause(&self) {
        self.shared.paused.store(true, Ordering::Relaxed);
    }

    pub fn resume(&self) {
        self.shared.paused.store(false, Ordering::Release);
        let _ = self.tx.send(Cmd::Wake);
    }

    pub fn is_paused(&self) -> bool {
        self.shared.paused.load(Ordering::Relaxed)
    }

    pub fn seek(&self, to: Duration) -> Result<()> {
        let frames = (to.as_secs_f64() * self.sample_rate as f64) as u64;
        self.shared.seek_target.store(frames, Ordering::Relaxed);
        self.shared.pos_frames.store(frames, Ordering::Relaxed);
        self.shared.eos.store(false, Ordering::Relaxed);
        self.shared.finished.store(false, Ordering::Relaxed);
        self.shared.gen.fetch_add(1, Ordering::Relaxed);
        let _ = self.tx.send(Cmd::Wake);
        Ok(())
    }

    pub fn set_volume(&self, v: f32) {
        self.shared.volume.store(v.to_bits(), Ordering::Relaxed);
    }

    pub fn position(&self) -> Duration {
        let frames = self.shared.pos_frames.load(Ordering::Relaxed);
        Duration::from_secs_f64(frames as f64 / self.sample_rate as f64)
    }

    pub fn is_empty(&self) -> bool {
        self.shared.finished.load(Ordering::Relaxed)
    }

    /// 诊断：欠载样本累计数（只在 `LX_DEBUG_AUDIO` 下打印）。
    pub fn underruns(&self) -> u64 {
        self.shared.underruns.load(Ordering::Relaxed)
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Stop);
        if let Some(h) = self._handle.take() {
            let _ = h.join();
        }
    }
}

/// 实时线程侧：只做无锁 pop + 乘以音量。
struct RingSource {
    consumer: rtrb::Consumer<Tagged>,
    shared: Arc<Shared>,
    channels: ChannelCount,
    sample_rate: SampleRate,
    /// 当前帧里的第几个样本（用于按帧推进 position）。
    sample_in_frame: usize,
}

impl Iterator for RingSource {
    type Item = f32;

    #[inline]
    fn next(&mut self) -> Option<f32> {
        // 暂停：输出静音、不消费缓冲（解码线程会把环形缓冲填满然后歇着）。
        // 注意暂停时不推进 sample_in_frame，恢复后从帧边界接着走。
        if self.shared.paused.load(Ordering::Relaxed) {
            return Some(0.0);
        }

        let cur_gen = self.shared.gen.load(Ordering::Relaxed);
        loop {
            match self.consumer.pop() {
                Ok(t) => {
                    // 代数不匹配 = seek/切歌前解出的陈旧样本，丢弃。
                    if t.gen != cur_gen {
                        continue;
                    }
                    if self.sample_in_frame == 0 {
                        self.shared.pos_frames.fetch_add(1, Ordering::Relaxed);
                    }
                    self.sample_in_frame += 1;
                    if self.sample_in_frame >= self.channels.get() as usize {
                        self.sample_in_frame = 0;
                    }
                    let vol = f32::from_bits(self.shared.volume.load(Ordering::Relaxed));
                    return Some(t.value * vol);
                }
                Err(_) => {
                    // 缓冲空：解码线程读到 EOF 就是播完了，否则是欠载（补静音）。
                    if self.shared.eos.load(Ordering::Relaxed) {
                        self.shared.finished.store(true, Ordering::Relaxed);
                    } else if self.shared.active.load(Ordering::Relaxed) {
                        self.shared.underruns.fetch_add(1, Ordering::Relaxed);
                    }
                    return Some(0.0);
                }
            }
        }
    }
}

impl Source for RingSource {
    #[inline]
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    #[inline]
    fn channels(&self) -> ChannelCount {
        self.channels
    }

    #[inline]
    fn sample_rate(&self) -> SampleRate {
        self.sample_rate
    }

    #[inline]
    fn total_duration(&self) -> Option<Duration> {
        let ms = self.shared.dur_ms.load(Ordering::Relaxed);
        (ms > 0).then(|| Duration::from_millis(ms))
    }
}

/// 解码线程：轮询命令 + 往环形缓冲里补样本。可以随便被抢占。
fn decode_thread(
    rx: mpsc::Receiver<Cmd>,
    mut producer: rtrb::Producer<Tagged>,
    shared: Arc<Shared>,
    channels: ChannelCount,
    sample_rate: SampleRate,
) {
    let mut current: Option<UniformSourceIterator<FileDecoder>> = None;
    // 解码线程自己记住「已经给哪个代数做过 seek」，避免重复 seek。
    let mut seen_gen: u32 = 0;

    // 无曲或暂停时阻塞。环满时按缓冲余量等待，命令可提前唤醒。
    // 实时回调不参与线程同步。
    // Wait at most 1/8 of a full ring. After a seek the old samples may
    // all be discarded in a single callback, so retry quickly until refilled.
    let refill = Duration::from_secs_f64(
        RING_SAMPLES as f64 / (8.0 * channels.get() as f64 * sample_rate.get() as f64),
    ).min(Duration::from_millis(80));
    let mut retry = refill;
    let mut full = false;
    loop {
        let cmd = if current.is_none() || shared.paused.load(Ordering::Acquire) {
            match rx.recv() {
                Ok(cmd) => Some(cmd),
                Err(_) => return,
            }
        } else if full {
            match rx.recv_timeout(retry) {
                Ok(cmd) => Some(cmd),
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
                Err(mpsc::RecvTimeoutError::Timeout) => None,
            }
        } else {
            match rx.try_recv() {
                Ok(cmd) => Some(cmd),
                Err(mpsc::TryRecvError::Disconnected) => return,
                Err(mpsc::TryRecvError::Empty) => None,
            }
        };
        full = false;
        match cmd {
            Some(Cmd::Play(d, generation)) => {
                current = Some(UniformSourceIterator::new(d, channels, sample_rate));
                seen_gen = generation;
                retry = Duration::from_millis(2);
                shared.eos.store(false, Ordering::Relaxed);
                shared.finished.store(false, Ordering::Relaxed);
                continue;
            }
            Some(Cmd::Wake) => continue,
            Some(Cmd::Stop) => return,
            None => {}
        }
        let Some(src) = current.as_mut() else { continue };

        // 这个代数要不要 seek？
        let cur_gen = shared.gen.load(Ordering::Relaxed);
        if cur_gen != seen_gen {
            seen_gen = cur_gen;
            retry = Duration::from_millis(2);
            let target = shared.seek_target.load(Ordering::Relaxed);
            let _ = src.try_seek(Duration::from_secs_f64(
                target as f64 / sample_rate.get() as f64,
            ));
            shared.eos.store(false, Ordering::Relaxed);
        }
        let tag = seen_gen;

        // 解码一批补进环里；满了就睡一会儿等消费。
        for index in 0..4096 {
            if producer.is_full() {
                full = true;
                break;
            }
            match src.next() {
                Some(v) => {
                    if index == 4095 {
                        retry = refill;
                    }
                    if producer.push(Tagged { value: v, gen: tag }).is_err() {
                        full = true;
                        break;
                    }
                }
                None => {
                    shared.eos.store(true, Ordering::Relaxed);
                    current = None;
                    break;
                }
            }
        }
    }
}
