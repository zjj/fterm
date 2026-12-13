# fterm

<img src="assets/fterm.png" alt="fterm 应用图标" width="128">

fterm 是一款面向 macOS 的本地终端。它使用 WarpUI 构建界面，以 Alacritty 作为终端核心。启动后直接进入本地 Shell，无需登录，也没有 AI Agent、云服务或遥测。

## 为什么叫 fterm？

`f` 取自玛丽·雪莱的《科学怪人》（*Frankenstein*），`term` 是 *terminal*（终端）的缩写。这个名字是对小说的致敬：fterm 把 WarpUI 的界面和 Alacritty 的终端核心「缝合」在一起，做成一个新的 macOS 终端。

## 功能

- **纵向标签**：在可折叠的侧栏中搜索、分组和拖拽排序。
- **嵌套分屏**：每个窗格运行独立的 Shell，可拖动分隔线调整大小。
- **终端查找**：在当前窗格的屏幕内容和滚动历史中搜索。
- **启动与重连**：本地终端每次启动都是新会话，不保存标签、分组、分屏或工作目录。若退出时正在使用 tmux，下次启动会自动重连仍在运行的会话。
- **本地设置**：可配置主题、等宽字体、字号和启动 Shell。应用自身无需联网运行。

## 从源码运行

需要 macOS、Rust、完整的 Xcode 和 Metal Toolchain。首次构建需要下载 Cargo 依赖。

在仓库根目录执行：

```sh
make
./target/debug/fterm
```

| 命令 | 用途 |
| --- | --- |
| `make test` | 运行库测试 |
| `make test-gui` | 运行 GUI 测试（需要 macOS 图形会话） |
| `make release` | 构建优化版本 |
| `make bundle` | 构建并打包 `.app`，完成后输出应用路径 |
| `make dmg` | 构建安装镜像 `target/fterm.dmg`，打开后可将 fterm 拖到「应用程序」 |

默认使用 ad hoc 签名打包应用。若要在 App Store 之外公开分发，请运行 `make dmg SIGN_IDENTITY='Developer ID Application: 证书名称 (TEAMID)'`，为应用和 DMG 签名，再手动提交 Apple 公证。

## 常用快捷键

| 快捷键 | 操作 |
| --- | --- |
| `⌘N` / `⌘T` | 新建窗口 / 标签 |
| `⌘D` / `⌘⇧D` | 向右 / 向下分屏 |
| `⌘W` | 关闭当前窗格 |
| `⌘F` | 在当前窗格中查找 |
| `⌘,` | 打开设置 |

从 macOS 菜单栏选择 **fterm → About fterm** 可查看版本和许可证。更多交互与实现细节见 [SPEC.md](SPEC.md)。

## 许可证

fterm 以 [AGPL-3.0-only](LICENSE) 发布，因为它不只使用 WarpUI，还直接编译了 [Warp 应用源码](vendor/warp/app/src/)中的纵向标签布局、标签分组、分屏树和 ANSI 调色板。构建也会引入 [sum_tree](vendor/warp/crates/sum_tree/Cargo.toml) 等继承 [Warp 工作区 AGPL-3.0-only 许可](vendor/warp/Cargo.toml)的依赖。因此，虽然 WarpUI 本身使用 MIT 许可，包含这些 AGPL 代码的完整应用不能仅按 MIT 许可分发。`-only` 表示适用 AGPL 第 3 版，不包含自动采用后续版本的许可。

第三方组件保留各自的许可证，包括 [WarpUI（MIT）](vendor/warp/LICENSE-MIT) 和 [Alacritty（Apache-2.0 / MIT）](vendor/alacritty/)。分发二进制时，请按 AGPL 要求向接收者提供对应源码，并保留第三方许可声明。
