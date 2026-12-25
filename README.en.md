<div align="center">

<img src="assets/banner.svg" alt="DeskGlaze" width="100%">

<br>

**A customizable desktop shell for Windows 11: a Dock and top bar that replace the taskbar, with adjustable looks and plugin support.**

*可自由定制的 Windows 11 桌面外壳：用 Dock + 顶栏替代系统任务栏，外观随心调，功能可用插件扩展。*

<br>

[![License](https://img.shields.io/github/license/perfree/deskglaze?style=for-the-badge&color=7a5cff)](LICENSE)
[![Stars](https://img.shields.io/github/stars/perfree/deskglaze?style=for-the-badge&logo=github&color=e0489b)](https://github.com/perfree/deskglaze/stargazers)
[![Last commit](https://img.shields.io/github/last-commit/perfree/deskglaze?style=for-the-badge&color=17a854)](https://github.com/perfree/deskglaze/commits/main)
<br>
![Windows 11](https://img.shields.io/badge/Windows_11-0078D4?style=for-the-badge)
![Rust](https://img.shields.io/badge/Rust-000000?style=for-the-badge&logo=rust&logoColor=white)
![Win32](https://img.shields.io/badge/Pure_Win32-0d6e84?style=for-the-badge)

### 🌏 [简体中文](README.md) ｜ **English**

[✨ Features](#-features) · [🚀 Usage](#-usage) · [🧩 Plugins](#-plugins) · [🎨 Customization](#-customization) · [🗺️ Roadmap](#%EF%B8%8F-roadmap) · [🔨 Building](#-building)

</div>

---

> [!NOTE]
> The app's interface and the plugin guide are currently in Chinese only.

https://github.com/user-attachments/assets/f132726a-ed70-4f90-89b3-f9efb504036b

## 💎 Highlights

| | |
| :---: | --- |
| 🪶 **Small** | Rust and plain Win32. A single exe of about 1 MB, no installer |
| 🫧 **Glassy** | Liquid glass, frosted glass, transparent or solid, with 15 built-in styles and 12 layouts |
| 🖥️ **Multi-monitor** | Every screen gets its own top bar and Dock, each with its own switch. Runs on x64 and ARM64 |
| 🧩 **Extensible** | A plugin is just a folder with a `plugin.ini`, installed online with one click |
| 🛟 **Safe** | Never injects into or kills Explorer, and leaves the Shell registry keys alone (when it takes over notification banners it changes each app's banner switch, and restores it on exit). The system taskbar comes back automatically after a crash |

## ✨ Features

- 🚢 **Dock**: magnification, running indicators, window previews, task progress and badges, recent files (jump lists), context menus, drag to reorder, drag in to pin, drag up to remove, drop files on an icon to open them, Recycle Bin; auto-hide always, only when a window is maximized or full screen, or only when a window covers the Dock
- 🎨 **Styles**: 4 materials and 15 presets; 12 color schemes (Nord, Catppuccin, Dracula, Gruvbox, Tokyo Night, Rosé Pine and more), each with a light and a dark version; light, dark, follow system or automatic at night; accent color, optionally taken from the wallpaper; monochrome, tinted or soft icons; running indicator style, borders, shadows and font; three slots for saving a complete setup
- 💧 **Real liquid glass** (optional, off by default): the GPU refracts whatever is behind the glass in real time, with bent edges and slight color fringing; nothing is redrawn while the picture is unchanged
- 🧭 **Layout presets**: macOS, Windows 11 / 10, classic taskbar, Ubuntu, GNOME, ChromeOS, elementary, Linux Mint, right-hand Dock, touch and compact. Switch with one click and go back any time
- 🔍 **App panel**: Frequent / All / Alphabet / Category tabs, plus your own groups for files, folders and apps, search with full pinyin or initials, seven views (grid, list, full screen, start menu, split, compact list, spotlight search); icons can zoom, rise, bounce or just highlight on hover; lists apps only, without uninstallers, documents or URLs
- 🪄 **Window animations**: genie effect when opening, closing, minimizing and restoring (on by default), and wobbly windows while dragging (off by default)
- 📏 **Top bar**: sits at the top, or at the bottom as a taskbar; start button, task icons, menus for the current app, tray icons, input method, battery, network, volume, clock (click it for a calendar with lunar dates and festivals, which can be turned off), virtual desktops; each tray icon can stay visible or go into the overflow, even when several belong to the same program (such as two WeChat accounts), with optional dragging in settings to reorder or move between the bar and overflow; the current user's picture and name can be shown at the top left (off by default); drag task icons and window buttons to reorder them; modules can be grouped into pills; it can hide while a window is maximized or full screen
- 📊 **Resource monitor**: CPU (including every core), memory, GPU, network, disks, battery and the busiest apps; open it from the control center or the `sysmon` plugin. Nothing is sampled while it is closed
- ⬇️ **Online updates**: asks GitHub for a new version once a day and tells you; nothing is downloaded or installed until you click. Falls back to mirrors when GitHub is unreachable, checks the SHA-256, and restores the old version if the new one does not start. Turn it off in Settings → System → 更新 (Updates)
- 🖥️ **Multiple monitors**: every screen gets its own top bar and Dock, each with its own switch; a Dock lists only the windows on its screen by default; scaling, wallpaper and full screen are handled per screen. See Settings → System → Displays
- 🖱️ **Hot corners**: rest the mouse in a screen corner to open the app panel, control center, notification center or task view, show the desktop, lock the screen and more (off by default)
- 🎛️ **Control center**: Wi-Fi, Bluetooth, dark mode, brightness, volume and output device, media controls, battery details, resource use and more: 30 modules, with your choice of which to show and in what order. Click the Wi-Fi icon to turn it on or off, or the rest of the tile to pick a network and enter its password; it only scans while that panel is open
- 🏝️ **Dynamic island**: provided by a plugin (install it from Settings → Plugins → Get plugins); shows several activities at once: music and lyrics (bars follow the actual sound, and the progress bar can be dragged), timers, stopwatch, download progress, microphone and camera use; when idle, two slots show the time, date, weather, CPU, memory or battery; it blends into the top bar when the bar has a background; or keep only a thin line at the top edge that expands when the pointer comes near; it also expands on hover when idle, with timers, recently copied text (kept in memory only) and a file shelf; plus alerts for volume, charging, low battery, headphones, network, Caps Lock and do not disturb, each with its own switch
- 🔔 **Notifications**: banners and a separate notification center (stacked by app, expand, clear, mute per app); apps that send no system notifications, such as WeChat and Feishu, still get a "new message" alert when their icon blinks. Requires permission in Windows Settings → Privacy → Notifications; without it, system notifications keep working as usual
- 🌍 **Languages**: English and Simplified Chinese; follows Windows by default, or pick one in Settings → System → Language. To add or adjust a translation, see `lang/en.ini`; a file with the same name in `%APPDATA%\DeskGlaze\lang\` overrides single lines
- ⚙️ **Settings window**: resize it from any edge, minimize or maximize it; the search box at the top left (`Ctrl+F`) finds any setting and jumps to it; each plugin gets its own settings page

## 🚀 Usage

| Action | How |
| --- | --- |
| ▶️ Start | Double-click `deskglaze.exe` (the system taskbar is hidden) |
| ⏹️ Quit and restore the taskbar | Leftmost top bar icon → Quit and restore the taskbar |
| 🛟 **Emergency restore** | Double-click `恢复系统任务栏.cmd` (keep it next to the exe), or run `deskglaze.exe --restore` |
| 🛡️ Control administrator windows | On by default, with one UAC prompt at first launch. Choosing No turns it off; turn it back on in Settings → System |
| 🔁 Start at login | Turn on “Start when I sign in” in Settings → System (off by default) |

Download `DeskGlaze-…-x64.zip` (`arm64` for PCs with an ARM processor) from [Releases](https://github.com/perfree/deskglaze/releases/latest) and **extract the whole folder** before running it. The program is not code-signed, so Windows may warn on first launch; choose More info → Run anyway. You can also [build it yourself](#-building).

## 🧩 Plugins

Plugins can appear in the top bar, the Dock or the dynamic island. A simple one takes only a few lines:

```ini
name=System monitor
icon=E9D9
text={cpu}%  {mem}%
every=2
menu=Task Manager | open=taskmgr.exe
```

The program itself ships without plugins. The dynamic island, weather, lunar calendar, to-do list, network speed, system monitor, now playing, lyrics, quick links, Dock clock and more are available under Settings → Plugins → Get plugins, with one-click install and update. The list comes live from the [plugin repository](https://github.com/perfree/deskglaze-plugins). If GitHub is slow, switch to jsDelivr, a proxy or your own proxy address; every file is checked against its SHA-256 and rejected if it does not match.

Plugins can also have their own panels: a script prints a few lines describing titles, lists, charts, buttons and a text box, and the app lays them out in the current theme.

📖 See the [plugin guide](https://github.com/perfree/deskglaze-plugins/blob/main/docs/writing.md) (in Chinese) for the full format. Pull requests with your own plugins are welcome in the [plugin repository](https://github.com/perfree/deskglaze-plugins).

## 🎨 Customization

Click the leftmost top bar icon and open DeskGlaze settings, or right-click an empty part of the Dock.

- **Dock**: bottom, left, right or hidden; icon size, width, height, spacing, corner radius, margin, alignment, magnification, middle-click action; app button first or last; optional dimming of apps that are not running; pinned folders can list their contents on click; right-click an icon to change its image
- **Icons**: replace those of the Dock, app panel, Recycle Bin, system logo, control center and more; images named after an app in the icon folder are picked up automatically; icons can be unified into rounded squares
- **Top bar color**: when transparent, text turns black or white to suit the wallpaper; when a window is maximized, the bar can stay the same (as on macOS), darken, match the window color or turn black
- **Top bar**: place each module left, center or right, or hide it, and change the order; height, width, floating mode, corner radius, font size, time format, lunar date next to the time, bold text, number of tray icons; the order of top bar plugins is set under Settings → Plugins; actions for the scroll wheel and for double-clicking an empty area
- **Panels**: material, tint and corner radius for the control center, notification center, calendar, menus and app panel; the app panel also has its own layout, size and icon settings
- **Notifications**: banner position, duration, do not disturb
- **Hotkeys**: add them to `config.ini`, for example `hotkey=ctrl+alt+t|wt.exe`; the target can also be `:apps`, `:control`, `:monitor`, `:settings` or `:autohide`, or `:plugin:<plugin id>` to open that plugin's panel. Choose Win under Settings → Hotkeys (`hotkey=win|:apps`) to open the app panel instead of the Start menu by tapping the Win key; Win+D and other combinations still work

Settings and logs are stored in `%APPDATA%\DeskGlaze\`.

## 🗺️ Roadmap

- [x] Bottom Dock + top bar
- [x] Plugin system
- [x] Layout presets: classic taskbar, side Dock and more
- [x] Multiple monitors
- [x] Online updates
- [x] ARM64 builds
- [ ] **More modules**: Windows terminal, title bars, close buttons and more, as separate optional modules

## 🔨 Building

Requires Windows 11 and [Rust](https://rustup.rs/).

```sh
git clone https://github.com/perfree/deskglaze.git
cd deskglaze
cargo test
cargo build --release
```

The program is built to `target\release\deskglaze.exe`. Put it in one folder with `dist\恢复系统任务栏.cmd`, and it is ready to use.

## ⚠️ Known limitations

<details>
<summary>Click to expand</summary>

- By default, liquid glass edges refract the wallpaper only and windows are just blurred. Turn on “Real liquid glass” to refract windows too
- Real liquid glass uses noticeably more memory (in one comparison, about 90 MB → 135–151 MB)
- Whether the island's progress bar can be dragged depends on the player: QQ Music does not let the system seek, so there it is display only
- The island's weather goes online only after you enter a city; the city name and its coordinates are sent to Open-Meteo
- With multiple monitors, tray icons, the dynamic island, notification banners and the settings window appear on one screen only (you choose which): apps can look up just one position for a tray icon
- Desktop WeChat, Feishu and similar apps draw their own popups instead of sending system notifications: when their icon blinks, the notification center can only record "new message" without the content, and their own popups still appear
- Notification banners do not support buttons or quick replies; use the system notification center for those
- While DeskGlaze shows its own banners, it turns off each app's "Show notification banners" switch in Windows Settings (only the ones that were on; notifications still reach the system notification center) and puts them back when you quit or turn the option off. After a crash the watchdog restores them, or run `deskglaze.exe --restore`
- Clicking a notification: if the app put a link in it (QQ does), the link is opened, which takes you to that conversation; otherwise the app is opened
- The genie effect covers windows controlled from the Dock and title bar buttons; shortcuts such as Alt+F4 and Win+D, and windows with their own transparency, keep the system animation
- When the Win key opens the app panel, it still opens the Start menu while a window running as administrator is in front: Windows does not let normal programs intercept its keys
- Only programs with a traditional menu bar can show their own menus in the top bar; others get generic Edit and Window menus
- Minimizing, maximizing, restoring and closing windows that run as administrator requires “Allow control of administrator windows”. Their menus in the top bar still do not work. The feature places a helper in `Program Files\DeskGlaze` and registers a scheduled task; to remove it, turn the setting off, then click “Remove administrator helper”. Standard (non-administrator) accounts are not supported
- Explorer keeps running (the desktop and file management need it), so its memory use does not go away
- The tray, progress bars, jump lists, notification detection and notification links rely on undocumented system behavior and may need updates after major Windows releases

</details>

## 💖 Acknowledgements

The design draws on publicly shared ideas from MacDock, glassbar, WiMac, AetherShell, ManagedShell and RetroBar. No code was copied from them.

## 📄 License

[MIT](LICENSE) © perfree

<div align="center">
<br>

**If you like it, please give it a ⭐!**

</div>
