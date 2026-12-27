# AnyRun

Windows 上的 Spotlight：`Alt+Space` 唤起，搜索软件（exe / 开始菜单快捷方式）和全部文件。
索引和查询复用正在运行的 Everything（1.4.1+ / 1.5），本程序不建索引。

## 下载

从 [Releases](https://github.com/cantonadong/AnyRun/releases/latest) 下载 `anyrun.exe`，放到固定位置后运行即可（Windows 10/11 x64，需先安装并运行 Everything）。
首次运行会登记开机自启，可在托盘图标右键菜单里关闭。

## 按键

| 按键 | 作用 |
| --- | --- |
| Alt+Space | 显示 / 隐藏 |
| ↓（输入框为空时） | 显示最近使用过的，最近的在上 |
| ↑ ↓ PgUp PgDn，Ctrl+Home / End | 选择 |
| 滚轮 | 滚动列表 |
| Enter / 单击 | 打开 |
| Ctrl+Enter / 右键单击 | 打开所在目录并选中该项 |
| Ctrl+Shift+Enter | 以管理员身份运行 |
| Ctrl+C（未选中文字时） | 复制完整路径 |
| Esc / 点击别处 | 关闭 |

可直接使用 Everything 语法，例如 `*.pdf`、`ext:psd`、`D:\Dev\ readme`。
托盘图标右键：显示、开机自启开关、清理记录、退出。

搜索时，用过的项目排在最前，越近使用越靠前。使用记录由 AnyRun 自己保存，只含选择过的项目和次数（最近 200 项），
位于 `%LOCALAPPDATA%\AnyRun\history.txt`，与 Everything 的运行历史互不影响。

## 结构

常驻的宿主进程只持有热键和托盘图标；搜索界面是按需拉起的独立进程，隐藏 15 秒后退出，
把输入法、外壳扩展等占用的内存全部归还。启动目标程序由另一个短命子进程完成。

## 从源码构建并安装

`powershell -ExecutionPolicy Bypass -File install.ps1`

需要 Rust 的 `stable-x86_64-pc-windows-gnullvm` 工具链，并且 llvm-mingw 的 `bin` 在 PATH 中。

## 诊断

`cargo build --release --features trace` 会把窗口显示、隐藏、退出的来源写到 stderr。