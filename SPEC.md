# fterm v0.4.0：Warp 界面 + Alacritty 终端

## 目标

在 macOS 和原生 Wayland（Linux）上以 WarpUI 和 Warp 的纵向标签源码构建本地工作区，终端使用 Alacritty 0.17.0 的 `alacritty_terminal`。打开窗口直接进入本地 shell：左边是可折叠分组的纵向标签，右边是当前终端。左侧栏是唯一的标签栏。不支持 X11 或 XWayland。

四项硬约束：**无 Agent、无云服务、无遥测、无应用登录**。不集成 Agent 或模型调用，不创建账号或匿名标识，不上传日志或崩溃信息，不自动联网检查更新。应用首次启动和日常使用都不依赖网络；用户主动在 shell 里运行 `ssh`、`curl` 等不受限制。

## 交互

| 项目 | 行为 |
| --- | --- |
| 窗口布局 | 左侧栏可调宽、可收起；单个标签时仍显示。右侧始终只显示当前标签的终端，侧栏展开时与终端网格之间保留 16 个逻辑像素的间距。收起后仍可用键盘切换。Linux 的 `--borderless` 隐藏本次运行所有窗口的原生标题栏，不改变全屏状态或合成器边框。 |
| 设置 | `⌘,` 或顶部齿轮打开 Settings。顶部导航分为 Theme、Font、Window、Shell 和 About，单个窗口记住上次打开的页；切页取消未提交的输入。导航和底栏固定，只有内容区滚动。点击面板内的文字或空白不会关闭，点击面板外、Done 或 Esc 可关闭。Restore all defaults 重置全部偏好，不会重启 Shell。 |
| 关于 | Settings → About 显示应用图标、当前构建版本、项目许可证和离线隐私说明，并借玛丽·雪莱的《科学怪人》介绍 fterm 如何将 WarpUI 界面与 Alacritty 终端核心拼接在一起。页面只读，不提供重置操作。macOS 顶部菜单栏的 fterm → About fterm 打开原生关于窗口，使用同一张应用图标。 |
| 主题 | fterm、Warp Dark、Warp Light、Dracula、Solarized Dark/Light 和 Gruvbox Dark/Light。色卡预览前景、背景和 ANSI 色。切换即时同步应用内所有窗口、侧栏、菜单和窗格；程序显式指定的 RGB 颜色保留。 |
| 启动 Shell | 默认使用系统 Shell。可选已安装的 zsh、bash、sh，以及在常见安装位置检测到的 fish；Custom 输入绝对可执行路径，Return 保存或 Esc 取消。指定 Shell 可切换登录模式（`-l`）。修改只影响新窗口、新标签和新分屏；`-e`/`--command` 优先。 |
| 标签 | `⌘T` 或侧栏 `+` 新建并激活；右键点击侧栏空白处或 `+` 可选 **New Tab** 或 **New Tab with Name…**，输入名称后回车创建，Esc 取消。tmux 模式下名称也会写入 tmux window。点击标签切换；双击标签名重命名；右键标签可恢复动态标题、移动到分组或关闭。手动命名的标签始终优先显示名称，不受侧栏主标题设置影响。 |
| 分组 | 可创建、重命名、折叠分组。标签可拖拽排序、移入其他分组或移出分组。折叠只隐藏列表行，不停止进程或切换当前终端；删除分组只解组，不关闭标签。 |
| 键盘 | `⌘N` 新窗口、`⌘T` 新标签、`⌘W` 关闭当前窗格、`⌘Q` 退出应用；沿用 Alacritty 的前后切换绑定、`⌘1` 至 `⌘8` 跳到对应标签、`⌘9` 跳到最后一个标签。编号按完整侧栏顺序计算，折叠不改变编号；切到折叠组中的标签时展开该组。 |
| 分屏 | `⌘D` 向右拆分，`⌘⇧D` 向下拆分；终端右键可向四个方向拆分，支持嵌套。新窗格继承当前工作目录并获得焦点。点击切换焦点，拖动分隔线调大小，双击恢复该层等分。 |
| 会话生命周期 | 每个窗格有独立的 shell、PTY、终端状态和滚动历史。切换标签保留布局和焦点。窗格关闭或 shell 退出时合并空位，最后一个窗格关闭时关闭标签。最后一个标签关闭后关闭该窗口；Linux 上最后一个窗口关闭后应用退出。支持 `-e` 和 `--hold`，不加载旧版 Alacritty GUI 配置或 daemon。 |
| 防误关 | 侧栏 Close Tab 关闭整个标签，多窗格必确认。`⌘W` 和 Close Pane 只针对当前窗格。发现前台任务、Shell 子进程、显式命令或无法确定空闲时提示。确认框在 fterm 窗口内居中显示，底部并排显示 **Cancel** 和醒目的 **Close Anyway**；按 Esc 或回车均取消。关闭窗口时确认框留在该窗口内，退出应用时显示在当前 fterm 窗口内，不会跨到另一个桌面。进程检查不保证识别 Shell 内建任务或已脱离 PTY 的进程。系统关机不阻塞。 |
| 终端查找 | `⌘F` 搜索当前窗格的网格与滚动历史，按字面匹配，含大写时区分大小写。自动选中并滚动至最近命中，`↩` / `⌘G` 向后、`⇧↩` / `⌘⇧G` 向前循环，`⌘C` 复制，Esc 退出。侧栏搜索保持独立。 |
| 输入与 TUI | 输入法预编辑不写入 PTY，macOS 的 UTF-16 偏移或 Wayland 的 UTF-8 字节偏移都转换为终端列。支持 Kitty CSI-u 按键协商、修饰键、替代键和关联文本；WarpUI 不提供完整按键释放和重复事件。支持 SGR、传统及 UTF-8 鼠标报告、移动、拖动、多步滚轮。右键以按下和释放一对上报，Shift 强制本地操作。 |
| 新标签目录 | macOS 用 Alacritty 的进程查询、Linux 用 `/proc/<pid>/cwd` 读取前台进程目录；取不到时沿用上次已知目录或用户主目录。不要把终端标题当作文件路径。 |
| 侧栏工具 | 搜索当前窗口的标题和目录，Return 切到首项，Esc 退出搜索。文件夹按钮将当前标签放入新组。拖拽以鼠标松开的位置为准：放到其他标签或组标题可移动，放到列表下方可移出组。 |
| View options | 搜索框右侧按钮打开 Warp 浮层。Tabs 展示标签和当前窗格信息，Panes 额外列出可点击的子窗格。Compact 可选主标题与一项附加信息；Expanded 展示其余可用信息。Command 使用终端动态标题，Working Directory 使用前台目录，Branch 用本地 Git 查询，缺少分支时标题回退到终端标题。可开启悬停详情。 |
| 鼠标取词与粘贴 | 鼠标悬停在终端网格上时显示 I 形指针。左键拖动按字符选择，双击按 Alacritty 的语义边界选词，双击后拖动按词扩选。松开左键时自动复制选中的文本，空选区不改变剪贴板。中键点击窗格粘贴剪贴板内容。程序接管鼠标时优先上报，按住 Shift 可在 fterm 内选择文本或中键粘贴。 |
| 右键 | 标签和组在点击位置弹出菜单，不改变布局。终端选区内提供 Copy，其他位置提供 Select all（含滚动历史），均提供 Paste 和 Paste on right-click 开关。程序请求鼠标上报时优先转发；Shift + 右键强制打开本地菜单。Esc 或点击外部关闭。 |

上表使用 macOS 键位。Linux 的应用快捷键使用 `Ctrl+Shift`，向下分屏和反向查找额外加 `Alt`；单独的 `Ctrl` 组合（包括 `Ctrl+C` 和 `Ctrl+D`）仍由终端接收。常用键位见 [README.zh-CN.md](./README.zh-CN.md#常用快捷键)。

### 工作区恢复

本地终端只在本次运行期间保留。退出后不保存或恢复本地窗口、标签、分组、目录、分屏或终端内容；旧存档中的本地布局也会忽略。Shell 自己的历史设置不变。

正常退出应用或关闭最后一个窗口时，仅为当前显示 tmux 的窗口在 `workspace.json` 记录会话名和侧栏显隐。文件与 `settings.json` 均位于 macOS 的 `~/Library/Application Support/NewTerm/`，或 Linux 的 `$XDG_CONFIG_HOME/fterm/`（未指定绝对路径时用 `~/.config/fterm/`）。没有正在显示的 tmux 会话时清除旧记录，下次普通启动只打开一个新的本地终端。若有记录则直接重连，不预启动本地 Shell；连接失败时显示原因并打开新的本地终端，不新建同名会话。显式 `-e` 窗口不参与保存或恢复。损坏的文件不会被自动覆盖或删除。

不做：命令块、独立命令编辑器、置顶、PR 链接、差异统计、Agent 状态、跨窗口搬移标签。

### 实验性 tmux 模式

没有上次记录时，默认启动本地终端。点击左侧栏顶部的切换按钮，在同一窗口中切换本地终端和 tmux 会话。按钮显示当前名称，菜单用勾标出当前选项；下方只显示当前选项的标签。切换不关闭本地 Shell，也不断开已连接的 tmux 会话，因此切回时保留原来的布局、选中标签和终端内容。左侧栏的 `+` 只在当前选项中新建标签；标签和分组保留各自的右键菜单。

| 侧栏切换菜单 | 行为 |
| --- | --- |
| Local Terminal | 切回本地终端。`⌘N` 仍会打开独立的本地窗口。 |
| tmux sessions | 列出专用 socket 上的会话，包括已断开的会话；点名称切换或连接。 |
| New tmux Session… | 输入新名称，回车创建，Esc 取消。支持中文和空格，不接受空名称、点、冒号或控制字符。重名时提示，不覆盖或重连已有会话。 |

`fterm --tmux "项目 A"` 创建或重连指定名称的会话，省略名称则使用 `fterm`。命令行也可用 `tmux -L fterm attach -t '=项目 A'` 连接。以 tmux 3.8 为基准，使用专用的 `fterm` socket 和 tmux 默认 Shell，不读取或修改默认 socket 上的会话。未安装 tmux、启动失败或连接中断时显示原因。`--tmux` 不与 `-e` 或 `--hold` 混用。

| fterm 界面 | 对应行为 |
| --- | --- |
| 当前视图 | 显示一个 tmux session。仍使用 fterm 界面，不显示 tmux 的状态栏或分隔线。 |
| 左侧标签 | 每个标签对应一个 tmux window。多窗格标签在名称后显示数量（如 `API (5 panes)`），不显示工作目录。`⌘T` 新建并选中对应窗口；按 tmux window ID 跟踪，不依赖名称或序号。 |
| 标签内分屏 | 每个窗格对应一个 tmux pane。`⌘D` 向右拆分，`⌘⇧D` 向下拆分；也可按 `Ctrl+B` 后按 `%` 向右拆分、按 `"` 向下拆分，或按方向键切换窗格。`Esc` 取消前缀，连按两次 `Ctrl+B` 将一次 `Ctrl+B` 发送给当前窗格。拖动分隔线调整 tmux 布局，输入只发送到目标 pane。 |
| 侧栏分组 | tmux window 名称采用 `组名 :: 标签名`，只识别第一个两侧带空格的 ` :: `。`支付 :: API :: 日志` 显示在「支付」组中，标签为「API :: 日志」；`模块::函数` 不分组。相同组名的标签集中显示。 |

在 tmux 模式下创建分组、移动到其他组、解组和重命名都会更新对应的 tmux window 名称，重新连接时从名称还原，不另存分组文件。分组名称不能包含 ` :: `。手动指定名称会关闭该窗口的自动命名；恢复动态标题后，组名前缀也会被替换。折叠状态仅在当前连接期间保留。主题仍由 fterm 管理。

在组内新建命名标签时，默认沿用当前组，也可输入完整的 `组名 :: 标签名` 指定其他组。若标签名本身仍能解析成分组，解组前会提示先改名，以免它被误移到另一组。名称随 tmux 会话保存；机器重启后若 tmux 会话丢失，仅凭命名规则无法恢复。

fterm 通过 tmux control mode 收发命令和事件，继续用 Alacritty 渲染各窗格。tmux 是 window、pane 和分屏布局的事实来源；从同一 socket 的其他客户端新建、拆分、调整大小或关闭时，fterm 同步更新。操作失败时显示原因，界面保持与 tmux 确认的状态一致。

tmux 窗格使用共同的终端字体和字号，不做单窗格缩放；拖动分隔线后在松开鼠标时提交尺寸。第一版支持平铺窗格，不支持浮动窗格。

关闭 fterm 应用窗口或退出应用只断开 tmux 连接，不结束 tmux 会话或进程。本地终端仍按原有规则确认关闭，即使当前显示的是 tmux。主动关闭标签或窗格才会结束对应的 tmux window 或 pane；多窗格标签、运行中任务或无法确认空闲时仍要提示。当前 tmux 会话结束时回到本地终端；后台会话结束不影响当前视图。重新连接从 tmux 恢复实际布局和当前可见终端内容；完整滚动历史和接入其他 tmux server 不在第一版范围内。

验收：从 fterm 新建两个标签并在其中一个标签内分屏，核对 tmux 的 window/pane 与画面一一对应，输入不串窗格。拖动分隔线后核对两端布局，再从同一 socket 的外部客户端拆分，确认 fterm 自动更新。记录一个持续运行任务的 PID，退出 fterm 后重连，确认 PID 不变、布局和可见画面恢复。主动关闭窗格时确认只结束对应任务；普通本地窗口的启动和恢复行为不变。

### 本地偏好设置

在 Settings → Window → New window size 点击当前尺寸，输入 `1200x720`，回车保存、Esc 取消。宽 640–8192、高 400–8192，单位为 macOS 逻辑点。Default 单独恢复 1040×660。仅影响新建和启动时恢复的窗口，不调整已有窗口，也不记忆拖动后的大小。

Settings → Font → Terminal font 列出本机安装的等宽字体，点击字体名选择，使用 − / + 调整字号（9–32 pt，默认 13 pt）。Line spacing 默认根据字体度量和字号计算基础行高，并加约 10% 的留白（向下取整为逻辑点）。用 − / + 微调留白（−4 至 +12 pt，不低于基础行高）；Reset 恢复自动计算并清除微调。旧配置的数字行距仍按固定附加值使用，不改变字号或列宽。macOS 默认 Menlo，Linux 从系统 Fontconfig 发现默认的无衬线界面字体和等宽终端字体。修改即时应用到所有窗口的终端网格，侧栏和菜单字体不变。已保存的字体不可用时提示并回退到平台默认字体和字号。按物理像素对齐 OpenGL 窗格与合成区域；分数缩放下也对齐栅格化字形，不改变行列布局。

同页的 Character spacing 可在字体的自然列宽上增加 0–4 pt（默认 0 pt），只加宽终端格子，不改变字形大小或行高。加宽后同一窗格可显示的列数可能减少。

终端格宽和基础行高使用光栅器在实际字号下初始化后的字体度量，放大字号时列宽随字形增长。

按住 `Ctrl` 或 `⌘` 滚动鼠标，向上放大、向下缩小鼠标所在窗格的字号（每格 1 pt，9–32 pt）。触控板累积滚动距离后调整。不改变键盘焦点，不向 TUI 发送该次滚动。局部缩放仅在当前窗格存活期间生效，修改全局字体、字号、行距或字距后统一重置。

窗口尺寸、终端字体、主题与启动 Shell 首次修改时写入 `~/Library/Application Support/NewTerm/settings.json`，通过同目录临时文件原子替换。示例：

```json
{"window_size":[1200,720],"font_family":"Menlo","font_size":13,"line_spacing":{"adjustment":0},"theme":"dracula","shell":"/bin/zsh","login_shell":true}
```

`theme` 支持 `classic`、`dark`、`light`、`dracula`、`solarized-dark`、`solarized-light`、`gruvbox-dark`、`gruvbox-light`。`shell` 为 `null` 时使用系统默认；自定义路径（例如 `/opt/homebrew/bin/bash`）不解析命令行或脚本参数。手动编辑后重启应用。配置无法解析时提示错误、使用默认值且不覆盖原文件。已保存的程序被移除时提示并使用系统 Shell。

## 源码边界

- **分屏：** [fterm 窗格视图](./src/panes.rs) 复用 Warp 的[拆分、排序和折叠逻辑](./vendor/warp/app/src/pane_group/split_tree.rs)，用本地 PTY 编号标识叶节点。
- **主题与设置：** [fterm 设置](./src/settings.rs) 复用 Warp 的[七套 ANSI 调色板](./vendor/warp/app/src/themes/ansi_palettes.rs)。Settings 面板、偏好存储与 Alacritty 启动选项由 fterm 适配。

- **界面：** [WarpUI](./vendor/warp/crates/warpui/) 负责窗口、输入、布局和合成（macOS 使用 Metal，Linux 使用 winit/Wayland 和 wgpu）。直接引入 [Warp 垂直标签布局](./vendor/warp/app/src/workspace/view/vertical_tabs/layout.rs)、[TabGroup](./vendor/warp/app/src/workspace/tab_group.rs) 和本地图标。
- **本地工作区：** [fterm](./src/lib.rs) 与[侧栏适配器](./src/sidebar.rs)连接上述组件和 PTY，不启动完整 Warp 客户端，也不注册身份、联网、遥测、崩溃上报或自动更新回调。此次复用的是实际源码子集，不是完整的 Warp Workspace。
- **终端：** [Alacritty](./vendor/alacritty/alacritty_terminal/) 负责 PTY、VT 解析、终端网格、选区与滚动历史。[终端视图](./src/grid.rs)把窗格内容转换为 `RenderableCell`，交给 [Alacritty 原生 OpenGL 渲染器](./vendor/alacritty/alacritty/src/renderer/mod.rs)绘制。不启动 Alacritty 的 winit 窗口或事件循环。
- **许可：** 组合工程使用 [AGPL-3.0-only](./vendor/warp/LICENSE-AGPL)，保留 [WarpUI MIT](./vendor/warp/LICENSE-MIT) 和 [Alacritty Apache-2.0](./vendor/alacritty/LICENSE-APACHE) 等许可。对外分发时需提供相应源码、修改和构建说明，不能只发应用包。

## 实现顺序

1. **先验证单窗口双会话。** 一个逻辑窗口保留一套窗口和渲染器，应用层将会话状态独立出来，用稳定的 `SessionId` 区分同一窗口内的 PTY 事件。终端唤醒、动态标题和退出事件必须按实际来源处理，不能按通知抵达时的活动标签处理。先验证后台输出、切回后的滚动位置以及快速切换时的退出归属，再做完整侧栏。
2. **再接入侧栏布局和输入。** 给渲染区明确预留左侧空间，不用悬浮遮盖终端内容；右侧实际尺寸用于更新当前 PTY 的行列。终端选区、鼠标上报和输入法候选位置都按右侧视口计算；后台会话切回时按当前视口调整。验证 Retina、窗口缩放、收起侧栏，以及侧栏获得焦点时文本不会落进 shell。
3. **最后补齐组织交互。** 每个窗口独立维护活动标签、顺序、分组和折叠状态。现有新建、切换、关闭标签动作接到同一套会话模型；不再为 macOS 侧栏标签创建顶部原生标签。接入重命名、拖放、键盘行为和错误提示。

## 验收

- **组织：** 新建两个窗口，各开至少 12 个标签。验证滚动、重排、跨组拖拽、折叠、删组只解组、快捷键顺序以及窗口间互不干扰。侧栏收起后仍可操作，展开后顺序不变。
- **隔离：** 在两个标签分别执行带不同标记的持续输出，反复切换；输出、动态标题、滚动历史不能串台。后台标签退出不能关闭当前标签；手动关闭一个标签不终止其他标签的 shell。PTY 启动失败时报告错误并保留原活动标签，不留下空标签。
- **终端回归：** 分别在 `vim`、`less` 和普通 shell 中验证缩放、中文输入法、鼠标、选择与粘贴；调整侧栏宽度后，用 `stty size` 核对 PTY 行列与右侧终端网格一致。
- **隐私：** 用全新用户配置、首次启动即断网，仍可完成新建、切换、分组和关闭。再在联网条件下观察应用及其辅助进程，验证启动、空闲、操作侧栏、退出时均无应用主动外连。测试 shell 使用干净配置，用户主动运行的联网命令单独区分。

## 终端渲染与基准

[原生渲染适配器](./src/native.rs)按窗口共享离屏 OpenGL 上下文（macOS 用 CGL，Linux 用 Wayland EGL）、Alacritty 字形缓存和帧缓冲。每个窗格独立提交字符、背景、光标、输入法预编辑与装饰线，按显示比例渲染。纯输出更新复用视图树，窗格内容、尺寸和比例未变时复用上一张图。变化的窗格通过 `glReadPixels` 读回 RGBA，翻转行序后由 WarpUI 合成，保留裁剪、分隔条和菜单层级。这不是零拷贝，也不是独立 Alacritty 窗口直出。

在 [fterm](./) 运行 `sh build.sh bench --offline --locked --bench render`。可设置 `FTERM_BENCH_FRAME="$PWD/target/render.png"` 保存结束后的 Metal 对照帧，或设置 `FTERM_BURST=1` 取消限速。

[基准](./benches/render.rs)使用四个独立 PTY，每个以每秒 120 批、每批 32 行输出 600 批彩色日志。四个终端均响应末尾光标位置查询后结束计时。CPU 按应用进程用户态和内核态总时间计算，单核为 100%，不含日志生产进程。FPS 和 P95 来自 WarpUI 绘制回调，不代表显示器实际呈现时间。

本机 Apple M4、1040×660 窗口、优化构建，交替运行上一版 Metal 网格与原生 OpenGL 窗格各五次，中位数如下。数据包含跨渲染器合成开销，不代表独立 Alacritty 的性能。

| 指标 | WarpUI Metal 网格 | Alacritty OpenGL + Metal 合成 |
| --- | ---: | ---: |
| CPU | 14.9% | 25.9% |
| CPU 时间 | 0.746 s | 1.304 s |
| 每秒绘制帧数 | 60.1 | 60.1 |
| P95 帧间隔 | 17.30 ms | 26.50 ms |
| 76,800 行完成时间 | 5.006 s | 5.011 s |

## 构建约定

在 macOS 安装 Rust、Xcode 和 Metal Toolchain。应用离线运行；首次构建需要获取 Cargo 依赖。仓库根目录为应用工程，[vendor](./vendor/) 保存 Alacritty 0.17.0 和 Warp 源码子集，不需要原来的相邻目录。为兼容升级，继续使用 NewTerm 的本地偏好与工作区目录，不要同时运行两个版本修改配置。在仓库根目录执行：

```sh
make            # 开发构建
make test       # 库测试
make test-gui   # GUI 测试
make release    # 发布构建
make bundle     # 发布构建并打包
make dmg        # 生成 target/fterm.dmg
```

也可以直接运行 `cargo build --locked`。WarpUI 在 macOS 通过 `xcrun` 获取 SDK 和 Clang 头文件，不从 `PATH` 上的其他 Clang 安装搜索头文件；Linux 的构建和运行依赖见 [README.zh-CN.md](./README.zh-CN.md#从源码运行)。

GUI 测试需要 macOS 图形会话或原生 Wayland 会话，会打开真实窗口和本地 shell。macOS 打包脚本从 [1024×1024 图标](./assets/fterm.png) 生成标准和 Retina 图标，输出临时目录中的签名包 `fterm.app`，不覆盖现有版本。
