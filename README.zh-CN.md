# Horizon

[English](README.md) | **简体中文**

GTA VI 的载具调校菜单，以独立 ASI 插件形式运行。

游戏中按 **F4** 打开调校界面，实时修改当前驾驶载具的动力、极速、操控、姿态与引擎声音，并按车型保存调校方案。按键可配置：设置 `LARP_MENU_KEY` 可换成其他键。

> **适用版本**：GTA VI build 1.0.2.1（Xbox Series X|S）。
> 菜单调用的原生函数按该 build 的偏移定位并逐项校验，其他版本无法工作。

## 功能

| 项目 | 说明 |
|---|---|
| Engine power | 引擎功率：马力或倍率 |
| Top speed | 极速上限 |
| Cam (idle lope) | 凸轮怠速与挺杆声 |
| Engine sound | 引擎音效，可换装其他车的声音或保留原车 |
| Car volume | 车辆音量 |
| Handling | 操控手感 |
| Wheels | 轮毂与车轮 |
| Stance | 车身姿态 |
| Saved tunes | 按车型自动保留：改动写入磁盘，下次进入同款车时自动恢复 |
| Reset to stock | 一键还原原厂设置 |

## 安装

1. 游戏需具备 `.asi` 加载环境（ASI loader，或所用 layer 的 `mods` 目录）
2. 将 `Horizon.asi` 放入该 `mods` 目录
3. 启动游戏，进入载具后按 **F4**

插件不需要宿主 layer 本身：游戏映像、输入与叠绘都由自身在进程内完成。

## 配合 VODKA 使用

[VODKA](https://github.com/skuza-oss/vodka) 是在 Windows 上运行 Xbox Series 版本的兼容层，Horizon 就是设计为放进它的 `mods` 目录。

1. 安装 VODKA，在启动器里完成首次设置
2. 打开 **Mods → Folders → Open folder**，会定位到 `vodka.exe` 同级目录下的 `mods` 文件夹
3. 把 `Horizon.asi` 复制进去
4. 回到启动器刷新列表，把 Horizon 打开
5. 游戏正在运行的话先退出——下次启动才会加载启用的文件
6. 启动游戏，进入载具后按 **F4**

不需要另装 ASI loader：VODKA 的原生 mod 加载器会映射该文件。Horizon 同样能在其他 ASI loader 下、脱离 VODKA 独立运行。

### VODKA 下的路径与开关

| 项目 | 位置 / 取值 |
|---|---|
| mods 目录 | `vodka.exe` 同级的 `mods`；若设置了 `LARP_MODS_DIR`，该额外目录会被优先搜索 |
| 调校存档 | `<LARP_DATA_DIR>\horizon\tunes.txt`；VODKA 默认 `%LOCALAPPDATA%\larp\data`（便携安装则为 `vodka.exe` 旁的 `data`）。未设置该变量时回退到 `%LOCALAPPDATA%\horizon\tunes.txt` |
| 日志 | 游戏可执行文件旁的 `horizon-asi.log`，不可写时退到 `%LOCALAPPDATA%\horizon\horizon-asi.log` |
| `LARP_VEH_MENU=0` | 关闭 Horizon 菜单 |
| `LARP_NO_MODS=1` | VODKA 停用全部原生 mod，Horizon 也会一起停用 |

### 按键冲突

VODKA 也占用了 **F11**：性能提示设为 *Always* 时它会显示/隐藏提示条，有警告出现时按 F11 会把它关掉直到重启游戏。所以 Horizon 默认改用 **F4**——VODKA 与游戏本身都没有占用。如果把 `LARP_MENU_KEY` 设成 `F9`、`F10` 或 `F11`，按一次会同时触发调校菜单和 VODKA。

## 操作

| 动作 | 键盘 | 手柄 | 作用 |
|---|---|---|---|
| 上下 | `↑` `↓` | 十字键 / 左摇杆 | 移动光标 |
| 左右 | `←` `→` | 十字键 / 左摇杆 | 调整数值 / 翻页 |
| 切换分区 | `Page Down` / `Page Up` | — | 下一个 / 上一个调校分区 |
| 确认 | `Enter` | `A` | 进入 / 确认 |
| 返回 | `Esc` / `Backspace` | `B` | 返回上一级 |
| 收起 | `F4` 或配置的按键 | — | 关闭菜单 |

菜单展开期间，游戏本身不接收键盘与手柄输入。

## 构建

环境要求：

- Windows
- Rust 1.88 或更新（edition 2024）
- DXC：优先取环境变量 `DXC` 指定的路径，其次取 `Windows Kits\10\bin\<最新版本>\x64\dxc.exe`（Windows SDK 自带），最后回退到 `PATH` 中的 `dxc`

```powershell
cargo build --release
```

产物为 `target/release/horizon.dll`，重命名为 `Horizon.asi` 后放入 `mods` 目录即可。

构建期由 `build.rs` 调用 DXC 把 `src/fui/fui.hlsl` 编译成 DXIL；`.cargo/config.toml` 固定了静态 CRT（`+crt-static`），成品不依赖额外运行库。

## 配置

| 环境变量 | 说明 |
|---|---|
| `LARP_MENU_KEY` | 打开菜单的按键，默认 `F4`。接受 `F1`–`F24`、`INS`、`DEL`、`HOME`、`END`、`PGUP`、`PGDN`、`TAB`、`SPACE`、单个字母或数字，或 `0x73` 这类原始虚拟键码。启动时读取 |
| `LARP_VEH_MENU=0` | 关闭调校菜单 |
| `HORIZON_NO_OVERLAY=1` | 不在画面上绘制菜单，其余功能照常（用于区分卡顿是否由绘制引起） |

## 日志

优先写入游戏目录下的 `horizon-asi.log`；不可写时退到 `%LOCALAPPDATA%\horizon\horizon-asi.log`。

## Credits

本项目源自 **REDLINE**，作者 [jackonick](https://github.com/jackonick)：
**https://github.com/jackonick/redline-menu**

直接复用自 REDLINE（GPL-3.0-or-later）的部分：

- `vehmenu` — 调校菜单
- `horizon_tune` — 调校数据与文案
- `fstyle`、`fui` — 界面样式与绘制（含 HLSL 着色器）
- `bench_route` 及其子模块（`handling`、`wheels`、`stance`、`smoke`、`carvol`、`enginesnd`）— 游戏侧原生调用

为本插件自行实现的部分：

- `title` — 在进程内定位游戏映像，不依赖 loader 传入
- `input` — 低级键盘钩子，替代 layer 的 gameinput 钩子
- `overlay` — 在 layer 的交换链上叠绘

游戏中定位原生函数处理器的思路参考 **ViceHook**（MIT）。

## 许可

GPL-3.0-or-later，全文见 [LICENSE.txt](LICENSE.txt)。

作为 REDLINE 的衍生作品，本项目同样以 GPL-3.0 发布；分发时请保留许可与上述致谢。
