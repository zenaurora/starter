# Starter

Starter 是一个使用 Rust 和 GPU 原生渲染的桌面启动器。它常驻菜单栏，通过一个浮动窗口搜索应用、文件和系统操作；数据保存在本机，不使用云同步、分析服务或网页视图。

**仅支持 macOS** · `Option+Space`

[下载 Starter 0.12.0 · macOS Apple Silicon](https://github.com/zenaurora/starter/releases/download/v0.12.0/Starter-0.12.0-macos-arm64.dmg) · [更新说明](docs/releases/0.12.0.md)

本次仅发布 arm64 安装包。Intel Mac 可继续使用 [0.11.0](https://github.com/zenaurora/starter/releases/tag/v0.11.0)。

## 功能

- 模糊应用搜索：支持中文名称和错字匹配
- 文件名、文件夹名和文件内容搜索
- 剪贴板历史与预览，支持查看完整文本、网址、文件路径和放大图片
- 快速提醒和系统命令
- CPU、GPU、内存、磁盘、网络和电源趋势，支持查看应用与进程占用
- 应用卸载、自动更新和配置管理
- 桌面壁纸预览、按主题定时轮换及全局快捷键切换
- [网络代理](docs/proxy.md)，内置 Concord，支持按应用分流、订阅与策略组、局域网共享、延迟和上下行测速、实时连接及流量统计
- 本机软件更新：多来源清单、右键更新、自动版本检测与按项执行（macOS）
- 常用收藏：直接输入或一键收藏剪贴板，自动命名，无需分类；支持搜索、置顶和复制
- 轻量待办：快速添加、完成、恢复和删除撤销，与定时提醒独立
- 端口排查：按端口 / 进程 / PID 查找 TCP 监听与 UDP 绑定，核实身份后操作进程
- 原生渲染、菜单栏常驻、无需外部终端

## 安装和启动

开发运行需要 Rust 1.100+（2024 edition）。Starter 使用 [Zed 官方 GPUI](https://github.com/zed-industries/gpui) 0.3.0 和对应的 `gpui_platform` 创建窗口并在 macOS 上渲染。[GPUI Kit](https://github.com/longbridge/gpui-kit/releases/tag/v1.2.0) 1.2.0 提供界面组件、图标和交互测试工具。

macOS 应使用 `.app` 包，以获得正确的菜单栏、图标和窗口行为：

```sh
bash scripts/bundle-macos.sh --debug
open target/debug/Starter.app
```

开发运行需要 macOS。启动后按 `Option+Space` 呼出窗口。设置可通过齿轮按钮、`⌘,` 或托盘菜单打开。

输入 `/` 列出全部可用功能与系统命令，每行右侧显示命令写法。继续输入英文前缀或中文名称筛选，例如 `/mon`、`/待办`、`/发票`；`↑↓` 选择，`Enter` 进入，`Esc` 返回。列出命令不扫描文件或启动资源监控。

## 常用操作

| 输入 | 作用 |
| --- | --- |
| `safari`、`微信` | 搜索应用，支持模糊匹配和中文名称 |
| `/f ui` | 搜索已配置目录中的文件和文件夹 |
| `/c launcher_hotkey` | 搜索文件内容 |
| `/path ~/Downloads 合同` | 仅在下载目录搜索文件名和文件夹名，也可写成 `/f /path ~/Downloads 合同` |
| `/c /path "~/My Project" 待确认` | 仅在指定目录中搜索文件内容 |
| `/uninstall 微信` | 搜索并卸载应用 |
| `/clip needle` | 搜索剪贴板历史 |
| `/remind 10m meeting` | 创建提醒 |
| `Lock`、`Sleep` | 执行系统操作 |
| `Restart`、`Shutdown` | 显示确认后执行系统操作 |
| `monitor`、`监控` | 打开资源监控 |
| `/monitor Chrome`、`/monitor 1234` | 按名称或进程 PID 筛选资源监控列表 |
| `/update`、`软件更新` | 搜索并打开本机软件更新面板 |
| `/save 发票`、`常用收藏` | 打开收藏并搜索内容 |
| `/todo 买牛奶`、`待办` | 打开待办，带入输入内容，再按 Enter 添加 |
| `/ports 3000`、`端口排查` | 查看指定端口的占用进程 |
| `/proxy`、`/代理` | 打开代理面板 |
| `/proxy apps Safari`、`/proxy rules`、`/proxy nodes` | 查找应用并指定代理、管理网络规则或切换节点 |
| `/proxy local`、`/proxy on`、`/proxy off` | 仅启动本地代理、开启系统代理、关闭代理 |
| `/proxy test`、`/proxy speed` | 批量测延迟、测当前节点上下行速率 |
| `/proxy connections`、`/proxy stats` | 查看实时连接或按应用、节点、日期统计的流量 |
| `/wallpaper`、`/wp`、`壁纸` | 浏览壁纸，设置轮换范围、间隔和快捷键 |
| `/prev`、`/next` | 立即切换到上一张、下一张壁纸 |

`↑↓` 选择，`Enter` 打开，`⌘+Enter` 在 Finder 中显示，`Shift+Enter` 复制路径。收藏应用会排在前面。

### 临时搜索目录

在「文件」或「内容」中点击「临时目录…」，也可以直接输入 `/path 目录 关键词`。目录可用绝对路径、`~` 或相对于用户主目录的路径。目录名有空格时可加引号或用 `\ ` 转义。切换文件和内容搜索时保留临时目录和关键词。路径不完整或不可访问时会提示原因，搜索会停在当前范围。

「恢复默认」移除临时目录并保留关键词。要长期修改搜索范围，点击「编辑搜索目录」或在搜索时按 `⌘,`，光标会直接定位到设置中的搜索目录输入框。临时目录不会写入设置。

### 剪贴板预览

输入 `/clip`，单击或用 `↑↓` 选择记录，右侧会显示图片、原文或文件路径。选中记录不会改写剪贴板。点击图片、「展开」或按 `⌘Y` 进入大图和全文视图。长文本和多文件列表可翻页。

在展开视图中，用方向键切换记录，按 `+` / `-` 缩放图片，按 `1` 查看 100%，按 `0` 适应窗口。放大后可拖动或滚动。按 `Esc` 回到原列表。双击列表记录或按 `Enter` 复制并收起窗口，按 `Shift+Enter` 复制并保留窗口。

### 资源监控

输入 `/monitor` 后默认显示 GPU 详情。点击任一指标切换详情，折线显示最近 60 次采样，`⌘P` 暂停或继续。各指标的来源、统计范围和硬件限制见[监控说明](docs/monitoring.md)。

用 `↑↓` 选择应用或后台进程，按 `Enter` / `⌘K`、右键或点击行末「操作」打开菜单。支持正常退出、强制退出、发送 SIGTERM 终止进程、定位和复制路径。终止进程和强制退出需要再次确认。正常退出允许应用提示保存或取消，列表会继续刷新，发送退出请求后可在列表中确认进程是否退出。

## 网络代理

点击首页「监控」右侧的「代理」打开总览，或使用菜单栏「Starter → 代理」、设置里的「代理」或 `/proxy`。在总览按 `Esc` 返回原来的搜索。打开面板不会开启代理。

先导入订阅或添加节点，在「应用代理」里给每个应用指定节点或策略组，单独暂停或恢复绑定。规则模式默认让未匹配流量直连。开启「系统代理」后，遵循 macOS 代理设置的应用才会自动接入。也可以只启动本地代理，手动将应用的 HTTP 或 SOCKS5 地址设为 `127.0.0.1:17890`。进程无法识别时，可以为每个应用分配单独的本机端口并手动填入。本版没有 TUN。

「应用代理 → 推荐方案」可预览 Safari、ChatGPT、Telegram 和 Steam 的地区分流。「代理节点」支持嵌套组、按地区和订阅自动更新成员、批量停用与诊断。「网络规则」提供 GeoIP、GeoSite 和 Rule-Set 选择器，可保存、导入与切换 Delin 分流方案。参见 [Delin 示例](docs/examples/Starter-example.dln) 和 [配置迁移说明](docs/proxy.md#分流方案与-delin)。

应用包包含 Concord。首次打包会下载固定版本的内核、对应源码、GeoIP 与 GeoSite 数据并校验 SHA-256。单独用 `cargo run` 调试时先运行一次 `bash scripts/prepare-concord.sh`。操作、配置迁移、凭据保护、实测范围和恢复步骤见[代理说明](docs/proxy.md)。

## 桌面壁纸

进入「设置 → 壁纸」选择全部壁纸或一个主题。点击缩略图或按 `←` / `→` 会立即更换当前连接的所有显示器的桌面壁纸。菜单栏「下一张壁纸」和可选的全局快捷键也能在窗口隐藏时使用。

主题范围、自动轮换、随机顺序和全局快捷键在保存后生效。默认关闭自动轮换，间隔为 30 分钟。开启后，Starter 在运行期间按文件名顺序循环，也可以随机换图。手动切换会重新计时。取消设置会放弃未保存的规则，保留已经换上的桌面。

壁纸库位于 `~/Library/Application Support/starter/wallpapers/`。点文件夹按钮可在访达中打开。可直接放入 JPEG、PNG、WebP、HEIC、TIFF 或 BMP 文件，或用子目录分组，最多支持两层目录。返回后点刷新即可。预览和轮换均使用本地文件。

新机器可在项目目录运行 `python3 scripts/install-omarchy-wallpapers.py` 安装 [Omarchy 静态壁纸](https://github.com/omacom/omarchy-themes-backgrounds)。脚本从固定版本下载并校验原图，保留原有文件。原图位于 `wallpapers/omarchy/<主题>/`，上游授权文件及 [Linux 壁纸脚本](https://github.com/omacom/omarchy/blob/quattro/bin/omarchy-theme-bg-next) 随同保存。脚本源码位于 `wallpapers/.upstream/omarchy/`，仅供查阅。Starter 使用 macOS 原生接口换图。

## 工作台：收藏、待办与端口

首页点击「工作台」，或用上面的搜索命令进入。收藏无需分类：在页面上方直接输入或粘贴内容，点击「收藏」或按 `⌘Enter` 保存；「收藏剪贴板」可一步保存剪贴板文本。名称自动取自内容首行，需要时再编辑名称与内容。`⌘N` 聚焦输入框。收藏左侧选择、右侧预览，`Enter` 复制，多行文本原样保留；保存和复制后均有反馈。右键或行末菜单可以编辑、置顶、删除和加入待办。未保存的内容在切换窗口时保留，放弃编辑修改需要确认。

待办输入后按 Enter 添加，点击圆圈完成；「已完成」中可恢复。完成与删除后可点击「撤销」。收藏加入待办时保留内容与链接，重复加入会恢复已有的阅读事项。

收藏与待办存在配置目录内的 `organizer.json`，仅本地存储。后台串行保存、原子替换；文件读取失败时保留原文件并显示原因，可点击重新读取。单条文本最多 256 KB，总计最多 5000 项 / 16 MB。

端口仅在首次进入、手动刷新（`⌘R`）和进程操作后扫描，不持续轮询。显示当前用户可见的 TCP 监听和 UDP 绑定，不含普通 TCP 客户端连接。纯数字搜索匹配完整端口号或 PID。右键复制地址、PID 或路径；终止、强制结束前显示影响范围并再次核对进程身份。不能核实身份的进程仅允许查看和复制。

## 卸载应用和 Mole

macOS 的“卸载并清理关联文件”功能需要单独安装 [Mole](https://github.com/tw93/Mole)：

```sh
brew install mole
```

Mole 是可选依赖，只用于扫描和清理应用的配置、缓存、日志等关联文件。Starter 不会自动安装 Mole。按 `/uninstall` 选择应用后：

- 已安装 Mole：Starter 在自己的任务面板中运行 Mole，显示 Mole 的文件预览、确认、进度和权限提示；不会打开 Kitty、Terminal 等外部终端。
- 未安装 Mole、Mole 版本不兼容或无法唯一匹配应用：Starter 会明确提示原因，并保留“仅移到废纸篓”选项。该选项只移除应用本体，不清理关联数据。

Mole 接口目前按 JSON 应用清单工作，已验证 Mole 1.59.0。Mole 的确认仍由 Mole 自己负责，Starter 不会根据终端输出自动确认删除。

## 本机软件更新

macOS 点击首页「软件更新」，或搜索 `/update` 打开。此功能直接集成在 Starter 中，不依赖旧的 `update-all` 脚本。

- 直接读取 Homebrew、npm/pnpm/Bun 全局包、uv tool、pipx、Cargo 和 rustup 的安装记录；支持多个已知 PATH 中的 Homebrew/Node 管理器实例。按安装来源和根路径标识项目，不按名称合并不同环境的同名包。
- 右键菜单首项直接更新单个软件，进度留在列表，按需展开详情。`⌘` 点击或 `Shift` 点击多选后才出现「更新所选」，批量执行前可查看所选项目；没有自动勾选或全量升级。每项使用独立终端任务，任一项失败或中断便停止后续队列，保留逐项结果。执行前核对安装来源、当前版本、固定状态和原安装参数。
- 打开面板后自动后台查询版本；「检查更新」或 `⌘R` 还会刷新 Homebrew 元数据。支持 npm/pnpm/rustup、Sparkle appcast、App Store 公开接口，以及应用文件名和 bundle ID 双重匹配的 Homebrew Cask 目录。自更新 cask 对比实际应用版本，避免被旧安装记录误导。检查失败、更新源待确认和未检查分别显示，不把网络失败当成已是最新。
- Homebrew 固定项不能更新；Node 更新交给原管理器、不强制 `--latest`，链接、别名和自定义来源交回原环境；uv/pipx 保留原安装策略；Cargo 仅在标准 registry 来源及安装参数完整时可执行，保留原 binaries、features、target、profile 和版本约束。
- 独立 CLI 只在已确认的原生安装位置或安装收据匹配时开放自更新，避免与包管理器重复管理。独立 Deno 的频道、Kimi 的产品版本或其他安装来源未确认时提供官方处理入口。App Store、macOS、Sparkle 和其他应用使用原更新入口；未知官网不猜测，不自动下载或替换应用。Conda/MacPorts/Nix/TeX/RubyGems/Yarn 目前只提供检测和说明入口，不承诺逐包自动更新。

官网安装的应用在右键菜单中提供「打开应用检查更新」：打开原应用并收起 Starter，需在原应用内检查和安装更新；这个操作不会直接触发第三方应用的更新命令。再次呼出 Starter 会保留软件更新列表和操作提示，打开失败时在面板显示原因。

右键菜单分组提供更新、固定 Homebrew 版本、多选、主页、访达定位和复制名称/路径，支持方向键、回车、Esc，并在窗口边缘自动避让。终端支持输入、复制与中断；返回列表后释放终端缓冲，仍可查看上次逐项结果。管理器可能调整依赖或同组包，计划页会提示。

性能上复用启动器的应用清单；本地清单按运行环境缓存 2 分钟，在线检查结果缓存 10 分钟，重复打开直接复用；最多 3 个检测进程并行，带超时、输出上限和取消回收。公开应用目录流式解析，只保留匹配记录；网络请求有超时、读取上限和取消检查。更新会取消正在进行的扫描，后台刷新保留选中项与滚动位置。终端只在开始执行时创建，搜索文本预先索引，列表虚拟化。路径来自进程环境和常见安装位置，不执行用户 shell 初始化脚本，不扫描所有项目虚拟环境或所有历史 Node 版本。更新完成后重新读取本地清单，不再次自动联网检查。

各来源的协议和限制见 [software-update-sources.md](docs/software-update-sources.md)。

## 设置和本地数据

设置包括启动快捷键、应用快捷键组、开机自启动、文件关联、主题、等宽字体、搜索目录、应用别名、自动更新和剪贴板历史。设置修改后立即生效；应用快捷键组可以一次打开多个应用。

数据位置：

- macOS：`~/Library/Application Support/starter`

新建配置使用「石墨深色」，已有配置保留原主题。设置中也可切换到「瓷白浅色」。

剪贴板历史最多保存 30 天、200 条记录和 100 MiB，单条上限为 16 MiB。图片在本地保存原件和缩略图，文件记录保存原路径。文件搜索遵循 `.gitignore`，跳过隐藏文件、`.git`、`node_modules`、`target` 和 `.cache`。

自动更新每 24 小时检查 GitHub Releases。下载后会校验大小和 SHA-256，再准备安装并重启；更新失败时原应用保持不变。

## 开发和发布

主程序和监控演示共用 [桌面启动逻辑](src/desktop.rs)。GPUI 异步打开窗口成功后才发送更新启动确认。升级时同时核对 `gpui`、`gpui_platform` 和 Kit 的版本约束，更新 `Cargo.lock`，再用 `cargo tree --locked -e normal -i gpui` 确认组件和应用共用同一版本。Kit 的默认功能名仍为 `gpui-pre`，在 1.2.0 中它选择官方 `gpui`。可选的 `gpui-fast` 后端未启用。

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
```

代理集成测试使用本地回环服务和临时目录。读取当前网络服务的只读测试需要已配置的 Wi-Fi 或以太网。

```sh
bash scripts/prepare-concord.sh
cargo test --locked --lib proxy:: -- --include-ignored
```

macOS 更新器测试：

```sh
bash scripts/bundle-macos.sh --debug
python3 scripts/test-macos-updater.py
```

macOS 全屏窗口、焦点恢复和中文输入回归测试（需要辅助功能权限）：

```sh
xcrun swift scripts/test-macos-fullscreen.swift --ime
```

推送 `v*` 标签会触发 GitHub Actions，构建 macOS DMG 并创建 GitHub Release。默认构建 Apple Silicon 和 Intel 两种架构，`v0.12.0` 仅构建 Apple Silicon 版本。发布说明放在 `docs/releases/<version>.md`。

卸载任务的实现教程见[内嵌卸载终端教程](docs/从零读懂Starter内嵌卸载终端.md)，性能优化说明见[性能优化记录](docs/优化路线.md)。

## 设计边界

Starter 的搜索、提醒、剪贴板和监控功能在本地运行。网络代理按用户设置转发流量、更新订阅和执行测速。其他网络请求用于 GitHub 更新检查和下载，以及打开软件更新面板后的公开版本检测、用户发起的软件源刷新和软件更新；软件更新由各软件原有的管理器或自身更新入口完成。macOS 的清理卸载由 Mole 负责，Starter 负责应用选择、路径校验、任务面板和进程生命周期；原生废纸篓卸载始终保留为不依赖 Mole 的回退方案。
