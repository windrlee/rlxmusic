<p align="center">
  <img src="assets/icon.iconset/icon_256x256.png" width="96" alt="RLxMusic">
</p>

<h1 align="center">RLxMusic</h1>

<p align="center">一款原生桌面音乐播放器，支持本地音乐、在线歌单和小窗播放。<br>无需注册，没有广告。</p>

## 主要功能

- **多源搜索**　一次搜索多个平台，自动合并重复歌曲，播放失败时尝试备用音源。
- **沉浸听歌**　打开播放页，跟随逐字歌词听歌，也可以在侧栏查看歌词。
- **管理曲库**　播放本地音乐，浏览排行榜，把喜欢的歌曲收进自己的歌单。
- **本地保存**　歌单、播放队列和偏好设置保存在你的设备上。

## 开始使用

从 [Releases](../../releases) 下载对应系统的安装包。打开「本地音乐」，点击「添加文件夹」，即可播放电脑里的歌曲。

如需在线播放，前往「设置 → 自定义源」，通过文件或链接导入你有权使用的 LX 兼容音源脚本。只导入可信脚本，脚本可以访问网络。

| 常用快捷键 | 操作 |
| --- | --- |
| 空格 | 播放或暂停 |
| ← / → | 快退或快进 5 秒 |
| ⌘ / Ctrl + ← 或 → | 上一首或下一首 |
| ⌘ / Ctrl + F | 搜索 |
| Esc | 退出沉浸播放或收起侧栏 |

## 使用声明

RLxMusic 供非商业学习和研究使用，不提供歌曲或音源脚本。未导入音源时，搜索、榜单和歌词等功能仍可能联网。项目未确认取得 TME 专项授权。请尊重版权，遵守[平台条款](docs/source-policy.md#tme)，并阅读[安装包使用说明](docs/source-policy.md#packages)。

## 致谢与许可

基于 Rust 和 [GPUI](https://github.com/zed-industries/gpui) 构建。感谢 [lx-music-desktop](https://github.com/lyswhut/lx-music-desktop) 和 [lx-music-am](https://github.com/xiehuanyi/lx-music-am)。

[构建与分发](docs/distribution.md) · [Apache-2.0](LICENSE) · [第三方声明](NOTICE)
