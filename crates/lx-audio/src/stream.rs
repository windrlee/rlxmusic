//! 边下载边解码的输入源。
//!
//! 以前 `play_url` 是「整首下载完 → 才起播」：一首 30~60MB 的 flac 或慢源要等好几秒，
//! 用户点了歌就干等。上游是 `<audio>`，浏览器自己就是「下到够解码的就先播」；
//! rodio/symphonia 是拉模式（`Read + Seek`），所以这里做一个**会等数据**的 reader：
//!
//! - 下载任务（tokio）边收边写 `<file>.part`，每写一块就 `advance(written)` 通知；
//! - `StreamReader::read` 在「当前位置还没下到」时等条件变量，而不是返回 EOF；
//! - 全部下完置 `done`，之后的行为与普通文件完全一致（还能 `Seek`）。
//!
//! 这样只要落盘够解码器读完容器头（`PREFETCH`）就能出声，剩下的边播边下。

use std::fs::File;
use std::io::{Error as IoError, ErrorKind, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// 起播前最少要落盘的字节数（够解码器读完容器头开始解码）。
pub const PREFETCH: u64 = 64 * 1024;

#[derive(Default)]
struct State {
    /// 已写到磁盘的字节数（单调递增）。
    written: u64,
    /// 响应头给的 `Content-Length`（没有就是 chunked 流）。
    total: Option<u64>,
    /// 下载任务已经结束（正常结束或失败）。
    done: bool,
    /// 失败原因（`done` 之后有效）。
    err: Option<String>,
    /// 被取消（切歌）：reader 立即 EOF，下载任务自己删临时文件。
    cancelled: bool,
}

struct Inner {
    state: Mutex<State>,
    cv: Condvar,
    cancelled: tokio::sync::Notify,
}

/// 下载任务与 reader 之间的共享状态（可克隆）。
#[derive(Clone)]
pub struct Stream(Arc<Inner>);

impl Default for Stream {
    fn default() -> Self {
        Self(Arc::new(Inner {
            state: Mutex::new(State::default()),
            cv: Condvar::new(),
            cancelled: tokio::sync::Notify::new(),
        }))
    }
}

/// 取消句柄：切歌/停止时让下载任务尽快退出。
#[derive(Clone)]
pub struct Cancel(Stream);

impl Cancel {
    pub fn cancel(&self) {
        {
            let mut st = (self.0).0.state.lock().unwrap();
            if st.cancelled {
                return;
            }
            st.cancelled = true;
        }
        (self.0).0.cv.notify_all();
        (self.0).0.cancelled.notify_waiters();
    }
}

impl Stream {
    // 先注册再检查状态，避免在两步之间丢失切歌通知。
    pub async fn cancelled(&self) {
        let notified = self.0.cancelled.notified();
        if !self.is_cancelled() {
            notified.await;
        }
    }

    pub fn same_request(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub fn failure(&self) -> Option<String> {
        self.0.state.lock().unwrap().err.clone()
    }

    /// A stream that is already complete (local file): `read` never blocks and `seek` works.
    pub fn complete(len: u64) -> Self {
        let s = Self::default();
        {
            let mut st = s.0.state.lock().unwrap();
            st.written = len;
            st.total = Some(len);
            st.done = true;
        }
        s
    }

    pub fn cancel_handle(&self) -> Cancel {
        Cancel(self.clone())
    }

    pub fn set_total(&self, total: Option<u64>) {
        self.0.state.lock().unwrap().total = total;
        self.0.cv.notify_all();
    }

    /// 下载任务写入了新的字节数。返回 false 表示已被取消，应当停止下载。
    pub fn advance(&self, written: u64) -> bool {
        {
            let mut st = self.0.state.lock().unwrap();
            st.written = written;
            if st.cancelled {
                return false;
            }
        }
        self.0.cv.notify_all();
        true
    }

    pub fn finish(&self) {
        self.0.state.lock().unwrap().done = true;
        self.0.cv.notify_all();
    }

    pub fn fail(&self, msg: String) {
        {
            let mut st = self.0.state.lock().unwrap();
            st.err = Some(msg);
            st.done = true;
        }
        self.0.cv.notify_all();
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.state.lock().unwrap().cancelled
    }

    pub fn written(&self) -> u64 {
        self.0.state.lock().unwrap().written
    }

    pub fn total(&self) -> Option<u64> {
        self.0.state.lock().unwrap().total
    }

    /// 等到下载完全部完成（或失败/取消），最多等 `budget`。
    /// 用在不读到文件尾就无法解码的容器（moov 在末尾的 m4a）。
    pub fn wait_finished(&self, budget: Duration) -> Result<(), String> {
        let deadline = Instant::now() + budget;
        loop {
            let st = self.0.state.lock().unwrap();
            if st.cancelled {
                return Err("已取消".into());
            }
            if let Some(e) = st.err.clone() {
                return Err(e);
            }
            if st.done {
                return Ok(());
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(format!("下载超时：{:?} 后仍未完成", budget));
            }
            let (g, _) = self.0.cv.wait_timeout(st, deadline - now).unwrap();
            drop(g);
        }
    }

    /// 等到「已落盘 >= bytes」或下载结束/失败/取消，最多等 `budget`。
    /// 返回 Err 是「起播前就失败/超时」。
    pub fn wait_ready(&self, bytes: u64, budget: Duration) -> Result<(), String> {
        let deadline = Instant::now() + budget;
        loop {
            let st = self.0.state.lock().unwrap();
            if st.cancelled {
                return Err("已取消".into());
            }
            if let Some(e) = st.err.clone() {
                return Err(e);
            }
            if st.written >= bytes || st.done {
                return Ok(());
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(format!("下载过慢：{:?} 内只收到 {} KB", budget, st.written / 1024));
            }
            let (g, _) = self.0.cv.wait_timeout(st, deadline - now).unwrap();
            drop(g);
        }
    }
}

/// 「正在下载的文件」的 `Read + Seek`：读到还没下到的位置就阻塞等待。
pub struct StreamReader {
    file: File,
    pos: u64,
    stream: Stream,
}

impl StreamReader {
    pub fn open(path: &Path, stream: Stream) -> std::io::Result<Self> {
        Ok(Self {
            file: File::open(path)?,
            pos: 0,
            stream,
        })
    }
}

impl Read for StreamReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        // 先等到「至少还有 1 字节可读」，再在锁外真正读文件。
        let want = loop {
            let st = self.stream.0.state.lock().unwrap();
            if st.cancelled {
                return Ok(0);
            }
            if self.pos < st.written {
                break (st.written - self.pos).min(buf.len() as u64) as usize;
            }
            if let Some(e) = st.err.clone() {
                return Err(IoError::other(e));
            }
            if st.done {
                return Ok(0); // 下完了，读到 EOF
            }
            let g = self.stream.0.cv.wait(st).unwrap();
            drop(g);
        };
        self.file.seek(SeekFrom::Start(self.pos))?;
        let got = self.file.read(&mut buf[..want])?;
        if got == 0 {
            // 刚写进页缓存但还没 flush 的极短窗口：小睡后重来，不当 EOF。
            std::thread::sleep(Duration::from_millis(2));
            return Ok(0);
        }
        self.pos += got as u64;
        Ok(got)
    }
}

impl Seek for StreamReader {
    fn seek(&mut self, from: SeekFrom) -> std::io::Result<u64> {
        let target = match from {
            SeekFrom::Start(n) => n as i64,
            SeekFrom::Current(d) => self.pos as i64 + d,
            SeekFrom::End(d) => {
                // 需要总长度：响应头给了就用，否则等下载结束。
                let len = loop {
                    let st = self.stream.0.state.lock().unwrap();
                    if st.cancelled {
                        return Ok(0);
                    }
                    if let Some(t) = st.total {
                        break t;
                    }
                    if st.done {
                        break st.written;
                    }
                    let g = self.stream.0.cv.wait(st).unwrap();
                    drop(g);
                };
                len as i64 + d
            }
        };
        if target < 0 {
            return Err(IoError::new(ErrorKind::InvalidInput, "seek before start"));
        }
        self.pos = target as u64;
        Ok(self.pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_for_bytes_and_then_serves_them() {
        let dir = std::env::temp_dir().join(format!("lx-stream-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let part = dir.join("a.part");
        std::fs::write(&part, b"").unwrap();

        let s = Stream::default();
        s.set_total(Some(8));
        let mut r = StreamReader::open(&part, s.clone()).unwrap();

        // 后台：0.2s 后写 4 字节、再 0.2s 后写剩下 4 字节。
        let w = s.clone();
        let p = part.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
            use std::io::Write;
            f.write_all(b"abcd").unwrap();
            w.advance(4);
            std::thread::sleep(Duration::from_millis(200));
            f.write_all(b"efgh").unwrap();
            w.advance(8);
            w.finish();
        });

        let mut buf = [0u8; 8];
        // 第一块会阻塞等待，但不会返回 EOF。
        let n = r.read(&mut buf).unwrap();
        assert_eq!(n, 4);
        assert_eq!(&buf[..4], b"abcd");
        let n = r.read(&mut buf[4..]).unwrap();
        assert_eq!(n, 4);
        assert_eq!(&buf[4..8], b"efgh");
        assert_eq!(r.read(&mut buf).unwrap(), 0, "下载结束后读到 EOF");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reports_download_error_as_io_error() {
        let dir = std::env::temp_dir().join(format!("lx-stream-err-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let part = dir.join("b.part");
        std::fs::write(&part, b"x").unwrap();
        let s = Stream::default();
        let mut r = StreamReader::open(&part, s.clone()).unwrap();
        s.fail("boom".into());
        let mut buf = [0u8; 4];
        let e = r.read(&mut buf).unwrap_err();
        assert!(e.to_string().contains("boom"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn seek_from_end_uses_total_length() {
        let dir = std::env::temp_dir().join(format!("lx-stream-seek-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let part = dir.join("c.part");
        std::fs::write(&part, b"0123456789").unwrap();
        let s = Stream::default();
        s.set_total(Some(10));
        s.advance(10);
        let mut r = StreamReader::open(&part, s.clone()).unwrap();
        assert_eq!(r.seek(SeekFrom::End(-4)).unwrap(), 6);
        let mut b = [0u8; 4];
        r.read_exact(&mut b).unwrap();
        assert_eq!(&b, b"6789");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn complete_stream_reads_and_seeks_like_a_plain_file() {
        let dir = std::env::temp_dir().join(format!("lx-stream-c-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("d.bin");
        std::fs::write(&f, b"hello world").unwrap();
        let s = Stream::complete(11);
        let mut r = StreamReader::open(&f, s).unwrap();
        let mut all = Vec::new();
        r.read_to_end(&mut all).unwrap();
        assert_eq!(&all, b"hello world");
        r.seek(SeekFrom::Start(6)).unwrap();
        let mut b = [0u8; 5];
        r.read_exact(&mut b).unwrap();
        assert_eq!(&b, b"world");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
