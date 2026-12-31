//! Deterministic real-window workloads. Opt in with LX_RENDER_BENCH and LX_PLAY_FILE.
use super::*;

pub(super) fn install(app: &mut LxApp, cx: &mut Context<LxApp>) {
    if std::env::var_os("LX_PLAY_FILE").is_none() {
        return;
    }
    match std::env::var("LX_RENDER_BENCH").as_deref() {
        Ok(mode @ ("lyrics" | "lyrics-manual")) => {
            app.side_panel = Some(SidePanel::Lyrics);
            app.lyric_built.lines = (0..240)
                .map(|i| lyric::LyricLine {
                    time: i as f64 * 3.0,
                    text: format!("第 {i} 行 · 歌词跟随测试"),
                    trans: Some(format!("Synchronized line {i}")),
                    ..Default::default()
                })
                .collect();
            eprintln!("[bench] lyrics 240");
            if mode == "lyrics-manual" {
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(Duration::from_secs(15))
                        .await;
                    let _ = this.update(cx, |app, cx| {
                        app.lyric_scroll_side
                            .set_offset(gpui::point(px(0.), px(-950.)));
                        app.lyric_manual_since = Some(std::time::Instant::now());
                        eprintln!("[bench] manual offset");
                        cx.notify();
                    });
                })
                .detach();
            }
        }
        Ok(mode @ ("scroll" | "scroll-pause" | "scroll-refresh")) => {
            let refresh = mode == "scroll-refresh";
            let pause = mode != "scroll";
            app.view = View::Search;
            app.keyword = "滚动测试".into();
            app.search_tab = SearchTab::Songs;
            app.rows = (0..1000)
                .map(|i| {
                    let song = lx_core::MusicInfo::online(
                        "kw",
                        i.to_string(),
                        format!("测试歌曲 {i}"),
                        "本地测试",
                    );
                    Row {
                        name: song.name.clone().into(),
                        singer: song.singer.clone().into(),
                        source: "kw".into(),
                        key: song.id.clone(),
                        pic: None,
                        raw: json!(song),
                    }
                })
                .collect();
            let mut delayed = Vec::new();
            if pause {
                // Distinct local fixtures exercise both GPUI and Core Animation
                // cover paths without introducing network variability.
                for k in 0..8 {
                    let pixel = [210 - 20 * k, 60 + 20 * k, 80 + 15 * k, 255];
                    let frame =
                        ImageFrame::from_bgra(64, 64, pixel.repeat(64 * 64), Duration::ZERO)
                            .unwrap();
                    let key = format!("fixture-{k}|{COVER_PX}");
                    let image = std::sync::Arc::new(RenderImage::from_frames([frame]));
                    if refresh {
                        // Keep fixture URLs out of the network fetch path.
                        app.cover_failed.push_back(key.clone());
                        delayed.push((key, image));
                    } else {
                        app.covers.insert(key, image);
                    }
                }
                for (i, row) in app.rows.iter_mut().enumerate() {
                    row.pic = Some(format!("fixture-{}", i % 8));
                }
            }
            cx.spawn(async move |this, cx| {
                let start = std::time::Instant::now();
                for i in 0..3600 {
                    cx.background_executor()
                        .timer(
                            (start + Duration::from_millis(2000 + i * 50))
                                .saturating_duration_since(std::time::Instant::now()),
                        )
                        .await;
                    if pause && (260..400).contains(&i) {
                        continue; // 15–22 seconds: controls must return at rest.
                    }
                    if this
                        .update(cx, |app, cx| {
                            let dy = if i / 200 % 2 == 0 { -14. } else { 14. };
                            (app.scroll_row, app.scroll_frac) = scroll_step_px_bound(
                                app.scroll_row,
                                app.scroll_frac,
                                dy,
                                56.,
                                54000.,
                            );
                            if i % 200 == 0 {
                                eprintln!("[bench] tick={i} row={}", app.scroll_row);
                            }
                            app.notify_page_scroll(cx);
                            #[cfg(target_os = "macos")]
                            if refresh {
                                if i >= 20
                                    && i % 10 == 0
                                    && let Some((key, image)) = delayed.pop()
                                {
                                    app.cover_failed.retain(|failed| failed != &key);
                                    app.covers.insert(key.clone(), image);
                                    eprintln!(
                                        "[bench] cover patched={}",
                                        app.moving_list.cover_ready(app, &key)
                                    );
                                }
                                // Three forced page paints during the second burst.
                                if matches!(i, 560 | 640 | 720) {
                                    eprintln!("[bench] invalidate at {i}");
                                    app.page_view.update(cx, |_, page| page.notify());
                                }
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
        }
        _ => {}
    }
}
