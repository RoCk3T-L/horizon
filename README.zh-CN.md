# Horizon

[English](README.md) | **简体中文**

GTA VI 的载具调校菜单，以独立 ASI 插件形式运行。

游戏中按 **F4** 打开调校界面，实时修改当前驾驶载具的动力、极速、操控、姿态与引擎声音，并按车型保存调校方案。按键可配置：设置 `HORIZON_MENU_KEY` 可换成其他键。

最后一个分区 **设置** 可在游戏运行中切换界面语言（英文、简体中文、俄语、德语、法语、西班牙语、巴西葡语），选择会记入调校存档，下次启动沿用。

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
| Reset to stock | 还原原厂设置，执行前先确认 |

## 安装

Horizon 是一个 ASI 插件，需要能加载 `.asi` 的环境。使用 [VODKA](https://github.com/skuza-oss/vodka) 时：

1. 安装 VODKA，在启动器里完成首次设置
2. 打开 **Mods → Folders → Open folder**，定位到 `vodka.exe` 同级的 `mods` 文件夹
3. 把 `Horizon.asi` 复制进去，回到启动器刷新列表并打开 Horizon
4. 游戏正在运行的话先退出，下次启动才会加载启用的文件
5. 启动游戏，进入载具后按 **F4**

任何其他 ASI loader 的 `mods` 目录同样可用；用 VODKA 时不需要另装 loader。

## 操作

| 动作 | 键盘 | 手柄 | 作用 |
|---|---|---|---|
| 上下 | `↑` `↓` | 十字键 / 左摇杆 | 移动光标 |
| 左右 | `←` `→` | 十字键 / 左摇杆 | 调整数值 / 翻页 |
| 切换分区 | `Page Down` / `Page Up` | — | 下一个 / 上一个调校分区 |
| 确认 | `Enter` | `A` | 进入 / 确认 |
| 返回 | `Esc` / `Backspace` | `B` | 返回上一级 |
| 还原原厂 | `R` | — | 在任意分区弹出确认，确认后还原 |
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
| `HORIZON_MENU_KEY` | 打开菜单的按键，默认 `F4`。接受 `F1`–`F24`、`INS`、`DEL`、`HOME`、`END`、`PGUP`、`PGDN`、`TAB`、`SPACE`、单个字母或数字，或 `0x73` 这类原始虚拟键码。启动时读取 |
| `HORIZON_LANG` | 界面语言：`en`、`zh-CN`、`ru`、`de`、`fr`、`es`、`pt-BR`。优先于设置分区里保存的选择；两者都没有时跟随系统界面语言（支持的语言），否则用英文 |
| `LARP_DATA_DIR` | 由宿主层（VODKA）设置：调校存档位于 `<dir>\horizon\tunes.txt`。未设置时用 `%LOCALAPPDATA%\horizon\tunes.txt` |
| `HORIZON_VEH_MENU=0` | 关闭调校菜单 |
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
