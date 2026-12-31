//! macOS 系统媒体接管：控制中心 / 键盘媒体键（▶❚❚ ⏭ ⏮）/ AirPods 等。
//!
//! 两个框架：
//! - `MPNowPlayingInfoCenter.defaultCenter()`：提供标题/歌手/时长/进度/播放状态
//!   → 控制中心、锁屏的「正在播放」区域
//! - `MPRemoteCommandCenter.sharedCommandCenter()`：注册 play/pause/toggle/next/prev
//!   的处理 block → 媒体键、AirPods 双击、控制中心按钮、耳机线控
//!
//! 设计：系统回调可能来自任意线程，且切歌要走 `LxApp` 的队列/随机/循环逻辑 ——
//! 所以回调**不直接操作播放器**，而是把命令 push 进全局队列；
//! 主线程 250ms 心跳（`LxApp::tick_media`）把队列取出并执行。
//! 状态同步（`sync_now_playing`）同样由心跳调用。
//!
//! 本文件只在 macOS 上编译（`mod mac_media` 的 `cfg` 在 main.rs 里）。

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};

/// 系统媒体键 → 应用内要执行的命令。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaCmd {
    Play,
    Pause,
    Toggle,
    Next,
    Prev,
}

/// 全局命令队列：媒体键回调 push，主线程心跳 drain。
fn queue() -> &'static Mutex<VecDeque<MediaCmd>> {
    static Q: OnceLock<Mutex<VecDeque<MediaCmd>>> = OnceLock::new();
    Q.get_or_init(|| Mutex::new(VecDeque::new()))
}

fn push(cmd: MediaCmd) {
    if let Ok(mut q) = queue().lock() {
        q.push_back(cmd);
    }
}

/// 主线程心跳调用：取出所有待执行的媒体键命令（FIFO）。
pub fn take_commands() -> Vec<MediaCmd> {
    match queue().lock() {
        Ok(mut q) => q.drain(..).collect(),
        Err(_) => Vec::new(),
    }
}

/// 注册系统媒体键的处理（进程启动时调用一次，幂等）。
pub fn install() {
    use block2::RcBlock;
    use core::ptr::NonNull;
    use objc2_media_player::{
        MPRemoteCommandCenter, MPRemoteCommandEvent, MPRemoteCommandHandlerStatus,
    };

    unsafe {
        let center = MPRemoteCommandCenter::sharedCommandCenter();
        let ok = MPRemoteCommandHandlerStatus::Success;
        // 注：`RcBlock::new` 闭包必须是 `'static`；命令对象由中心持有。
        // 各个命令的 handler 都只 push 一个 MediaCmd（不在这里直接操作播放器）。
        type Handler = RcBlock<dyn Fn(NonNull<MPRemoteCommandEvent>) -> MPRemoteCommandHandlerStatus>;
        let play: Handler = RcBlock::new(move |_: NonNull<MPRemoteCommandEvent>| {
            push(MediaCmd::Play);
            ok
        });
        let pause: Handler = RcBlock::new(move |_: NonNull<MPRemoteCommandEvent>| {
            push(MediaCmd::Pause);
            ok
        });
        let toggle: Handler = RcBlock::new(move |_: NonNull<MPRemoteCommandEvent>| {
            push(MediaCmd::Toggle);
            ok
        });
        let next: Handler = RcBlock::new(move |_: NonNull<MPRemoteCommandEvent>| {
            push(MediaCmd::Next);
            ok
        });
        let prev: Handler = RcBlock::new(move |_: NonNull<MPRemoteCommandEvent>| {
            push(MediaCmd::Prev);
            ok
        });
        let _ = center.playCommand().addTargetWithHandler(&play);
        let _ = center.pauseCommand().addTargetWithHandler(&pause);
        let _ = center.togglePlayPauseCommand().addTargetWithHandler(&toggle);
        let _ = center.nextTrackCommand().addTargetWithHandler(&next);
        let _ = center.previousTrackCommand().addTargetWithHandler(&prev);
        // 让这几个命令处于可用状态（默认是 enabled 的，但显式设一次更稳）。
        center.playCommand().setEnabled(true);
        center.pauseCommand().setEnabled(true);
        center.togglePlayPauseCommand().setEnabled(true);
        center.nextTrackCommand().setEnabled(true);
        center.previousTrackCommand().setEnabled(true);
    }
}

// Control Center extrapolates elapsed time from the playback rate. Republish
// only changes, including seeks or when a buffered stream stops advancing.
#[derive(PartialEq)]
struct NowPlaying {
    title: String,
    singer: String,
    playing: bool,
    duration: f64,
    artwork: Option<String>,
}

struct Published {
    info: NowPlaying,
    position: f64,
    at: std::time::Instant,
}

impl Published {
    fn current(&self, info: &NowPlaying, position: f64, now: std::time::Instant) -> bool {
        if info != &self.info {
            return false;
        }
        if info.title.is_empty() {
            return true;
        }
        if !info.playing {
            return self.position == position;
        }
        let expected = self.position + now.duration_since(self.at).as_secs_f64();
        (expected - position).abs() < 0.75
    }
}

thread_local! {
    static PUBLISHED: RefCell<Option<Published>> = const { RefCell::new(None) };
}

/// 同步「正在播放」信息到控制中心/锁屏。
///
/// `cover` = 当前歌曲的封面图片字节（JPEG/PNG 原始字节，与 `url` 对应的 key）。
/// `cover_key` 用来避免每帧重建 artwork：只有换歌（或同一首歌的封面刚下载完）
/// 时才重新造 `MPMediaItemArtwork`。
pub fn sync_now_playing_with_cover(
    title: &str,
    singer: &str,
    playing: bool,
    pos_secs: f64,
    dur_secs: f64,
    cover_key: Option<&str>,
    cover_bytes: Option<&[u8]>,
) {
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2_foundation::{NSDictionary, NSNumber, NSString};
    use objc2_media_player::{
        MPMediaItemPropertyArtist, MPMediaItemPropertyPlaybackDuration, MPMediaItemPropertyTitle,
        MPNowPlayingInfoCenter, MPNowPlayingInfoPropertyElapsedPlaybackTime,
        MPNowPlayingInfoPropertyPlaybackRate, MPNowPlayingPlaybackState,
    };

    let info = NowPlaying {
        title: title.to_owned(),
        singer: singer.to_owned(),
        playing,
        duration: dur_secs,
        artwork: cover_key.filter(|_| cover_bytes.is_some_and(|b| !b.is_empty())).map(str::to_owned),
    };
    let at = std::time::Instant::now();
    if PUBLISHED.with(|cell| {
        let mut published = cell.borrow_mut();
        if published.as_ref().is_some_and(|old| old.current(&info, pos_secs, at)) {
            return true;
        }
        *published = Some(Published { info, position: pos_secs, at });
        false
    }) {
        return;
    }

    if title.is_empty() {
        reset_artwork_cache();
        unsafe {
            let center = MPNowPlayingInfoCenter::defaultCenter();
            center.setNowPlayingInfo(None);
        }
        return;
    }

    let title_v = NSString::from_str(title);
    let artist_v = NSString::from_str(singer);
    let dur_v = NSNumber::new_f64(if dur_secs.is_finite() { dur_secs } else { 0.0 });
    let pos_v = NSNumber::new_f64(pos_secs);
    let rate_v = NSNumber::new_f64(if playing { 1.0 } else { 0.0 });
    let any = |o: Retained<NSString>| -> Retained<AnyObject> { unsafe { Retained::cast_unchecked(o) } };
    let num = |o: Retained<NSNumber>| -> Retained<AnyObject> { unsafe { Retained::cast_unchecked(o) } };

    // 封面：只有 key 变了才重造 artwork（每帧重建会白烧 CPU + 让控制中心闪）。
    let mut keys: Vec<&NSString> = unsafe {
        vec![
            &*MPMediaItemPropertyTitle,
            &*MPMediaItemPropertyArtist,
            &*MPMediaItemPropertyPlaybackDuration,
            &*MPNowPlayingInfoPropertyElapsedPlaybackTime,
            &*MPNowPlayingInfoPropertyPlaybackRate,
        ]
    };
    let mut values: Vec<Retained<AnyObject>> = vec![any(title_v), any(artist_v), num(dur_v), num(pos_v), num(rate_v)];

    if let Some(art) = cached_artwork(cover_key, cover_bytes) {
        keys.push(unsafe { &*objc2_media_player::MPMediaItemPropertyArtwork });
        values.push(unsafe { Retained::cast_unchecked(art) });
    }

    let info = NSDictionary::from_retained_objects(&keys, &values);
    unsafe {
        let center = MPNowPlayingInfoCenter::defaultCenter();
        center.setNowPlayingInfo(Some(&info));
        center.setPlaybackState(if playing {
            MPNowPlayingPlaybackState::Playing
        } else {
            MPNowPlayingPlaybackState::Paused
        });
    }
}

// ── 封面 artwork 缓存 ────────────────────────────────────────────────────────
//
// `MPNowPlayingInfoCenter` 的 `artwork` 是一个 `MPMediaItemArtwork` 对象，系统会
// **异步**调它的 `imageWithSize:` 来拿缩略图（控制中心、锁屏、AirPlay 各要一次）。
// 所以不能每帧重建：把最近一次的 `(key, Retained<MPMediaItemArtwork>)` 缓存下来，
// 换歌才重建。`Retained` 不是 Send/Sync，所以用 `thread_local!`。

thread_local! {
    static ARTWORK: RefCell<Option<(String, objc2::rc::Retained<objc2_media_player::MPMediaItemArtwork>)>> =
        RefCell::new(None);
}

fn reset_artwork_cache() {
    ARTWORK.with(|c| *c.borrow_mut() = None);
}

/// 取/造当前歌曲的 artwork。`cover_key` 为 None 或字节为空时返回 None（不写 artwork）。
fn cached_artwork(
    cover_key: Option<&str>,
    cover_bytes: Option<&[u8]>,
) -> Option<objc2::rc::Retained<objc2_media_player::MPMediaItemArtwork>> {
    let (key, bytes) = (cover_key?, cover_bytes?);
    if bytes.is_empty() {
        return None;
    }
    // 缓存命中：同 key 直接复用（哪怕这一帧没拿到字节也没关系）。
    let hit = ARTWORK.with(|c| {
        c.borrow()
            .as_ref()
            .filter(|(k, _)| k.as_str() == key)
            .map(|(_, a)| a.clone())
    });
    if hit.is_some() {
        return hit;
    }
    let art = build_artwork(bytes)?;
    ARTWORK.with(|c| {
        *c.borrow_mut() = Some((key.to_string(), art.clone()));
    });
    if std::env::var_os("LX_DEBUG_UI").is_some() {
        println!("[ui] media artwork built key={key} bytes={}", bytes.len());
    }
    Some(art)
}

/// 把图片字节造一个 `MPMediaItemArtwork`（boundsSize 给 0 = 让系统自己问 size）。
fn build_artwork(bytes: &[u8]) -> Option<objc2::rc::Retained<objc2_media_player::MPMediaItemArtwork>> {
    use block2::RcBlock;
    use core::ffi::c_void;
    use core::ptr::NonNull;
    use objc2::rc::Retained;
    use objc2::AllocAnyThread;
    use objc2_app_kit::NSImage;
    use objc2_core_foundation::CGSize;
    use objc2_foundation::NSData;
    use objc2_media_player::MPMediaItemArtwork;

    unsafe {
        // 把字节包成 NSData → NSImage（真正解码在这里）。
        let data = NSData::dataWithBytes_length(bytes.as_ptr().cast::<c_void>(), bytes.len());
        let image = NSImage::initWithData(NSImage::alloc(), &data)?;
        // `imageWithSize:` 每次返回同一张原图（系统会自己缩）；返回 null 会让
        // 控制中心那块留空。block 持有 `image` 的 Retained，返回时把所有权
        // 交给系统（autorelease_return = +0 引用）。
        let handler = RcBlock::new(move |_size: CGSize| -> NonNull<NSImage> {
            // 返回 +0（autorelease）的所有权；`NonNull` 是 block 签名的要求。
            // SAFETY: autorelease_return 的返回值非空（image 是合法 Retained）。
            unsafe { NonNull::new_unchecked(Retained::autorelease_return(image.clone())) }
        });
        let artwork = MPMediaItemArtwork::initWithBoundsSize_requestHandler(
            MPMediaItemArtwork::alloc(),
            CGSize { width: 0.0, height: 0.0 },
            &handler,
        );
        Some(artwork)
    }}


#[cfg(test)]
mod tests {
    use super::*;

    /// 1x1 透明 PNG（最小合法图，用来验 NSImage 真能解码 + artwork 真能取图）。
    const PNG_1X1: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f,
        0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0a, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    /// 造出来的 artwork 必须能被系统按 size 取到图（控制中心就是这么拿缩略图的）。
    /// 返回 null 的话控制中心那块就是空的 —— 这里直接断言非空。
    #[test]
    fn artwork_returns_image_for_requested_size() {
        use objc2_core_foundation::{CGPoint, CGSize};
        let art = build_artwork(PNG_1X1).expect("1x1 PNG 必须能造出 artwork");
        unsafe {
            let img = art.imageWithSize(CGSize { width: 64.0, height: 64.0 });
            assert!(img.is_some(), "MPMediaItemArtwork.imageWithSize 返回了 None");
            let size = img.unwrap().size();
            assert!(size.width > 0.0 && size.height > 0.0, "取到的图尺寸为 0: {size:?}");
        }
        let _ = (CGPoint { x: 0.0, y: 0.0 },);
    }

    /// 坏字节不该 panic（封面 url 可能是 404 的 HTML/空内容）。
    #[test]
    fn artwork_rejects_garbage_bytes() {
        assert!(build_artwork(b"not an image").is_none());
        assert!(build_artwork(&[]).is_none());
    }

    /// 系统「正在播放」里必须真的带上 artwork 这个 key（控制中心靠它显示封面）。
    /// 这是对 `MPNowPlayingInfoCenter` 的真实读写，不只是构造对象。
    #[test]
    fn now_playing_info_carries_artwork() {
        use objc2_foundation::NSString;
        use objc2_media_player::{MPMediaItemPropertyArtwork, MPNowPlayingInfoCenter};
        sync_now_playing_with_cover(
            "测试歌",
            "测试歌手",
            true,
            1.0,
            200.0,
            Some("test-cover-key"),
            Some(PNG_1X1),
        );
        unsafe {
            let center = MPNowPlayingInfoCenter::defaultCenter();
            let info = center.nowPlayingInfo().expect("nowPlayingInfo 应当已写入");
            let key: &NSString = &MPMediaItemPropertyArtwork;
            let art = info.objectForKey(key);
            assert!(art.is_some(), "nowPlayingInfo 里没有 artwork");
        }
        // 清空后不应再留着（停止播放）
        sync_now_playing_with_cover("", "", false, 0.0, 0.0, None, None);
        unsafe {
            let center = MPNowPlayingInfoCenter::defaultCenter();
            assert!(center.nowPlayingInfo().is_none(), "空标题应当清空 nowPlayingInfo");
        }
    }
}

#[test]
fn media_metadata_tracks_seeks_pause_and_artwork() {
    use std::time::{Duration, Instant};
    let at = Instant::now();
    let info = || NowPlaying {
        title: "test".into(), singer: String::new(), playing: true,
        duration: 100.0, artwork: None,
    };
    let old = Published { info: info(), position: 3.0, at };
    let later = at + Duration::from_secs(10);
    assert!(old.current(&info(), 12.9, later));
    assert!(!old.current(&info(), 3.0, later));
    assert!(!old.current(&NowPlaying { playing: false, ..info() }, 13.0, later));
    assert!(!old.current(&NowPlaying { artwork: Some("x".into()), ..info() }, 13.0, later));
}
