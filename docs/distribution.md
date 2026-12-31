# 源码与安装包分发核对

## 源码候选版

[依赖清单](dependencies.tsv) 记录 Cargo 声明和许可证据摘要。[来源清单](sources.tsv) 对应 765 个带 SHA-256 的注册表包、25 个固定 Git 提交的包和 11 个工作区包。工作区包含修改过的 Metal 渲染器，修改说明和上游通知见项目根目录 NOTICE。外部包通过 Cargo 获取，不把 Cargo 缓存、SDK 或预编译库复制进源码快照。

来源清单逐项保留 AND 组合。对于 OR 组合，优先选择包内实际附带的许可。dunce 1.0.5 选择 CC0-1.0，brotli-decompressor 6.4.1 选择 BSD-3-Clause，self_cell 和 r-efi 选择 Apache-2.0。19 个 MPL-2.0 包逐项列出未修改源码地址和摘要。清单不代表已将每个包都链接到程序中。

- [Apple 绑定的上游说明](../licenses/upstream/540ae4c81adb5f64a9f61e222b688880da24300e.txt) 涉及 23 个包。4 个 MIT 包另附条文，其余选择 Apache-2.0。尚需复核 SDK 派生内容和二进制分发条件。
- libfuzzer-sys 0.4.13 的 README 另列 libfuzzer 子目录的 NCSA 许可。未进入四个桌面目标默认普通依赖或构建依赖。若今后引入，需要核对对应版本的 NCSA 通知。
- webpki-roots 使用 CDLA-Permissive-2.0。打包涉及数据集时同时核对原包条文。不要用主项目许可替换上游通知。

## 可重复检查

在受信环境准备好锁定依赖后运行以下命令。清单生成器使用 Python 3.11 或更高版本。核对变更后再用 tools/sources.py 的 --write 选项更新来源清单。

```sh
python3 tools/inventory.py --all-targets --strict
python3 tools/sources.py
python3 tools/desktop_deps.py
git diff --exit-code --stat -- docs/dependencies.tsv
```

## 安装包仍待检查

需要逐个平台核对最终链接和打包的文件，保留适用的版权、许可证、修改说明和 NOTICE，检查 MPL 对应源代码可达性与版本匹配，核实 SDK 和运行时再分发条件。普通及构建依赖图包含编译工具，无法直接代替最终安装包清单。私有审查工作流不上传安装包。

参考 [Apache-2.0 第 4 节](https://www.apache.org/licenses/LICENSE-2.0)、[MPL-2.0 第 3 节](https://www.mozilla.org/en-US/MPL/2.0/)、[CDLA-Permissive-2.0](https://cdla.dev/permissive-2-0/)。

## 第三方通知包

运行 `python3 tools/desktop_notices.py` 在内存中按四个目标分别组装并逐文件读回校验。用 `--out` 指定一个新的本地目录可保存四个 ZIP。目录应放在候选仓库外。每份含项目 LICENSE、NOTICE、补充署名、上游条文、来源与摘要映射、按 SHA-256 去重的依赖许可文件。私有审查只验证，不上传。包中依法保留的第三方署名可能包含上游联系方式，须在随安装包交付前检查。

本次本地核验覆盖 macOS ARM 432 项、macOS Intel 437 项、Linux 557 项、Windows GNU 409 项。数字来自对应目标的 Cargo 普通依赖和构建依赖，包含构建工具。最终安装包仍须核对 SDK、系统运行时、许可条文和实际随附文件。不要将这些 ZIP 当成可直接分发的安装包。

## 移植文件

运行 `python3 tools/upstream.py` 校验固定来源的许可与修改标记。用 `--compare` 依次提供 AM、Desktop 的本地 Git 仓库，可以从记录的提交重新读取原始文件复核，不依赖当前工作区版本。仅在更新来源且完成复核时加 `--write`。摘要统一换行后计算。AM 的开发桥接程序没有进入候选版。单独重建的 Buffer 包由 tools/bundle_js.py 校验。

## 可选服务的通知包

运行 `python3 tools/desktop_notices.py --all-modes` 核对四个目标的默认构建、`lx-service/bili-metadata` 和 `lx-service/bili`。加上 `--out` 和候选仓库外的新目录可保存 12 个 ZIP。默认文件名保持不变，可选构建的文件名另带模式后缀。每份均按相应 Cargo 特性单独解析，固定压缩条目时间，逐文件读回核对。私有审查不上传 ZIP。

| 目标 | 默认 | 仅查询 | 完整服务 |
| --- | ---: | ---: | ---: |
| macOS ARM | 432 | 433 | 433 |
| macOS Intel | 437 | 438 | 438 |
| Linux | 557 | 558 | 558 |
| Windows GNU | 409 | 410 | 410 |

两种可选构建均增加 bili-dl 0.1.0。包数量相同不说明启用的功能相同。检查拒绝默认模式包含该依赖、可选模式遗漏该依赖，以及任一模式带入 libfuzzer-sys。源码检查同时拦截常见动态库、静态库、安装包和以其他扩展名提交的可执行文件。以上未检查最终链接产物和安装包。

## macOS 实物检查

使用独立的构建目录，在候选版根目录生成默认构建。以下命令只在仓库外新建本地审查包，不安装、不上传。工具读取当前工作区的依赖图，必须配合同一源码和默认功能构建的二进制使用。输出目录必须不存在。

```sh
export CARGO_TARGET_DIR="$PWD/../review-build"
export RUSTFLAGS="--remap-path-prefix=$HOME=/build --remap-path-prefix=$PWD=/src"
cargo build --offline --locked --release -p rlxmusic
python3 tools/mac_review.py "$CARGO_TARGET_DIR/release/rlxmusic" ../review-mac
```

本轮默认配置 0.1.0 的应用源码对应 ecdb3e6。ARM 追加 --target aarch64-apple-darwin，将该目标目录内的二进制传给 mac_review.py。分别生成临时签名、ZIP、SHA256SUMS 和外置 audit.json。最低系统版本按原打包设置为 macOS 12，尚未实测最低系统。

| 默认包 | 直接系统链接 | 通知包文件 | MPL 源码包 | 真实桌面验收 |
| --- | ---: | ---: | ---: | --- |
| Intel | 21 | 319 | 18 | macOS 15.8.3 桌面启动、窗口和本地播放通过 |
| ARM | 22 | 315 | 18 | 交叉构建，待测 |

[Apple Xcode 协议第 2.4 节](https://www.apple.com/legal/sla/docs/xcode.pdf)区分 macOS 站外分发和 App Store。此处仅针对站外测试包。两个二进制均记录 SDK 15.5。Metal 着色器由随仓 GPUI 源码构建。每个应用包只含主程序、Info.plist、图标、项目许可及通知、使用说明、第三方通知包和签名资源。未随附 SDK、系统框架、编译器、音源脚本或额外动态库。已核对直接链接、运行库搜索路径、解压后内容和可执行权限、签名与通知摘要。临时签名仅用于本地完整性检查，未做开发者身份签名、公证或 Gatekeeper 验收。runtime 只覆盖静态打包范围。动态加载、启动及音频输出仍需通过 artifact 实机检查。

所有模式的通知包都附带使用声明和 mpl/ 目录。按 docs/sources.tsv 中锁定的版本和 SHA-256 从离线 Cargo 缓存取原始 .crate 文件，缺失或摘要不符即停止。接收方可直接解开 gzip tar 源码包。参见 [MPL 2.0 第 3.2 节](https://www.mozilla.org/en-US/MPL/2.0/)。

## Windows 与 Linux 便携包

在目标系统上运行 python3 tools/portable_review.py linux ../review-linux 或 python3 tools/portable_review.py windows ../review-windows。准备锁定依赖，设置 RUSTFLAGS 路径映射，使用仓库外新目录。可用 --objdump 指定 GNU objdump。

脚本仅在本地离线构建默认配置，生成未签名便携 ZIP。只收录主程序、LICENSE、NOTICE、说明及通知包。需复核 audit.json 中的导入库、系统依赖和 SDK 生成内容。尚无这两个目标的本轮实物。

Linux 也可在已有本地 Docker 引擎的干净候选 Git 仓库运行 bash tools/linux_container.sh ../review-container。该脚本要求本地 Unix 套接字，使用工具链文件指定版本的 Rust slim Bookworm 镜像，限制为两个 CPU。仅将已提交文件以 tar 流交给容器，挂载新的产物目录。镜像、系统开发库及锁定依赖需要网络下载。随后 Cargo 离线构建，导出 ZIP、版本、摘要及审查记录。退出清除容器，保留基础镜像。不会安装容器引擎或触发 CI。macOS 容器引擎仍需要 Linux 虚拟化环境。构建成功也需要在 Linux 图形桌面验证声音和窗口。

便携包工具会先检查编译器、objdump 及目标库。没有自定义 RUSTFLAGS 时自动映射用户目录和源码目录。Windows 默认查找 Windows SDK 的 x64 fxc.exe，也可提供 GPUI_FXC_PATH。按固定 GPUI 版本核对着色器源码摘要和 16 份编译结果，检查其是否嵌入 EXE。此检查不代替 SDK 分发条款和实际启动审核。

## 两条交付流程

源码使用 [源码审查表](review.json)。共用协议问题按[安装包已知风险](source-policy.md#packages)提示，缺少声明、许可文件或产物证据仍会阻塞。安装包需复核运行条件，额外使用 [安装包审查表](package-review.json)。两者均需本地私有词表、干净工作区、完整候选历史及 Python 3.11 以上。命令只读，不会联网、提交、上传或改变仓库可见性。

| 命令 | 检查范围 |
| --- | --- |
| `python3 tools/review.py --source` | 仅检查源码，包含随仓文件、来源、平台地址及 13 项记录 |
| `python3 tools/review.py --package windows` | 源码加 Windows 安装包。其他可用值为 linux、macos-arm、macos-intel |
| `python3 tools/review.py --release --artifact-dir ../archives` | 保留原来的完整核对入口，要求源码和四个安装包均通过 |

[随仓文件清单](bundled-files.json) 记录 50 个文件的 SHA-256，统一 CRLF 与 LF。涵盖 vendor、licenses、项目许可和通知、移植滑块、生成的 JS 包。新增、删除或变更需核对来源和修改点后再更新。外部依赖由 Cargo 按锁文件另取，候选源码没有附送这些依赖的构建产物。仅在该范围内将源码依赖审查标为完成。

有已核验项的目标须用 --artifact-dir 指定存放实际 ZIP 的目录。缺少文件或 SHA-256 不符会阻止通过。更改版本、架构、功能或重新签名后重新审查。

每个平台分别记录 SDK、运行时、随包通知和最终产物四项。复核时把文件摘要、构建版本和相应检查记录写入 evidence，再更新对应状态。机器检查验证记录完整性，不判断外部授权。某平台通过不会放行其他平台。源码通过也不会自动发布。

## 四平台草稿构建

[工作流](../.github/workflows/draft.yml) 仅供公开主仓库使用。私有仓库和 fork 跳过整个构建。默认分支手动运行或推送 v 开头的版本标签可触发。标签必须与 Cargo.toml 的三段版本相符，提交必须是默认分支当前头部。正常推送代码、拉取请求和首次导入 main 不会触发。授权写入分支和版本标签前应核对维护者权限。

| 运行环境 | 默认产物 | 自动核验 |
| --- | --- | --- |
| macOS Intel | ZIP、DMG | 架构、临时签名、包内容与映像校验 |
| macOS ARM | ZIP、DMG | 架构、临时签名、包内容与映像校验 |
| Windows x64 GNU | ZIP、NSIS 安装程序 | 导入库、着色器、文件清单和安装程序格式 |
| Ubuntu 24.04 amd64 | ZIP、DEB | 动态依赖、桌面项、解包比对 |

预检后创建或复用同版本、同一提交的 Draft Release。各任务向该草稿追加 ZIP、安装包和独立审查 JSON。与同名文件摘要不一致时停止，不替换或删除资产。失败时草稿可能只含部分文件。优先仅重跑失败任务。重新打包造成摘要变化时应先由维护者检查旧草稿，避免覆盖已有结果。四个目标均成功后再核对 12 个附件并添加 SHA256SUMS。工作流没有公开发布步骤，不使用远程缓存或 Actions 产物中转。

这些是待验证的候选包。自动打包与正式发布审批分开。每次新构建都要用对应摘要复核，不能沿用本地包结论。正式分发前需完成安装、启动、播放、运行库、签名状态和随包声明复核。未签名或未公证情况需明确告知用户。默认包保留五平台与自定义源，B 站仍可选编译。请勿在草稿中填写密钥或个人信息。

## 首轮构建后的验收

旧版绑定的两个 macOS ZIP 已含通用声明与上游许可。新打包流程进一步点名五个平台，在生成原生安装包前同时读取用户说明和通知包内的使用说明，检查两份内容一致，并核对随附许可。已有验收仅对原摘要有效。

| 目标 | 工作流提供的证据 | 仍需完成 |
| --- | --- | --- |
| macOS ARM | 架构、签名完整性、DMG 校验和、通知清单 | 在 Apple Silicon 上安装、启动、播放，核对窗口和声音 |
| Linux | ELF 动态依赖、DEB 依赖及解包比对、通知、摘要 | 复核工具链和运行库分发范围，核对包内通知，在桌面系统安装和试播 |
| Windows | DLL 导入、着色器、安装程序格式、通知、摘要 | 复核 SDK 及 DLL、安装后文件和通知，在桌面系统安装和试播 |
| macOS Intel | 新 ZIP 和 DMG 的摘要及签名完整性 | 新构建与本地已验收包摘要不同时重新核验 |

根据实际附件更新 package-review.json，保留对应版本和校验值，再运行完整检查。草稿生成不自动改写审查记录。
