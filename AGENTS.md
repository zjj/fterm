# 仓库导航

先读 [SPEC.md](SPEC.md) 确认预期行为，再按下表定位源码。应用自己的逻辑在 [src/](src/)；[vendor/](vendor/) 是构建所需的 Warp 和 Alacritty 源码。索引时默认跳过 `target/`（构建产物）；仅在追踪上游行为或 `#[path]`、`include!` 引用时进入 `vendor/`。

| 要查找的内容 | 从哪里开始 |
| --- | --- |
| 启动、CLI 参数、窗口和操作分发 | [src/main.rs](src/main.rs) 是入口；[src/lib.rs](src/lib.rs) 包含 `run`、`Workspace`、`Action` 和窗口内的键盘处理 |
| 侧栏、纵向标签、分组和拖拽 | [src/sidebar.rs](src/sidebar.rs) |
| 分屏树、窗格布局和分隔线 | [src/panes.rs](src/panes.rs) |
| 会话、PTY、按键编码、鼠标协议和查找 | [src/terminal.rs](src/terminal.rs) |
| 终端网格、IME 光标和渲染 | [src/grid.rs](src/grid.rs) 准备终端内容；[src/native.rs](src/native.rs) 通过 Alacritty OpenGL 渲染，再由 WarpUI Metal 合成 |
| 工作区保存与恢复、关闭确认 | [src/workspace.rs](src/workspace.rs) |
| 主题、字体、启动 Shell 和偏好存储 | [src/settings.rs](src/settings.rs)；原生 About 菜单和共用文案在 [src/about.rs](src/about.rs) |
| 构建、签名与 DMG | [Cargo.toml](Cargo.toml)、[Makefile](Makefile)、[build.sh](build.sh) 和 [bundle.sh](bundle.sh) |
| 测试与性能 | `make test` 运行源码模块中的库测试；`make test-gui` 运行 [tests/gui.rs](tests/gui.rs)；渲染基准在 [benches/render.rs](benches/render.rs) |
