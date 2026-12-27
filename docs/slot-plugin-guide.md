# 托盘子窗口插槽（`slot=tray_child`）插件开发规范与指引

本文档描述 DeskGlaze 的通用声明式插槽能力 **`slot=tray_child`**，用于在不修改 DeskGlaze 主程序的前提下，把第三方挂靠到系统任务栏（`Shell_TrayWnd`）的原生子窗口透明托管进 DeskGlaze 顶栏。

---

## 1. 通用性与能力边界

DeskGlaze 主程序本身**不包含任何特定软件的硬编码逻辑**，插槽能力完全通过 `plugin.ini` 声明驱动，支持**同时激活多个插槽插件**。

### 当前适用范围
- 以 `WS_CHILD` 挂靠到主屏 `Shell_TrayWnd`（含 `ReBarWindow32 -> MSTaskSwWClass`）下的第三方任务栏小工具 / 监控窗。
- 同时兼容提权进程（如管理员权限运行的监控工具）：DeskGlaze 运行于 `asInvoker`，**绝不对被托管子窗口调用 `SetParent` / `SetWindowPos`**，只操作自身拥有的代理 `Shell_TrayWnd` 和虚拟边界子窗口。
- 无需启动任何后台脚本进程，零额外常驻内存开销（可选的一次性 `run=` 除外）；未启用任何插槽插件时完全保持 DeskGlaze 原有隐藏 `Shell_TrayWnd` 行为。

### 当前不支持（暂未规范化扩展）
- 副屏任务栏（`Shell_SecondaryTrayWnd`）。
- 顶层独立悬浮窗（`WS_POPUP` 等非 `Shell_TrayWnd` 子窗口）。
- Dock 或灵动岛位置（`slot=tray_child` 会强制归入顶栏 `place=bar`）。
- 需要获取键盘焦点的交互控件（代理窗口固定带有 `WS_EX_NOACTIVATE`）。

---

## 2. 目录结构与安装位置

遵循 DeskGlaze 标准插件目录约定：

```text
%APPDATA%\DeskGlaze\plugins\<插件ID>\plugin.ini
```

- `<插件ID>` 建议使用小写字母、数字、连字符（例如 `argus`、`net-speed-widget`）。
- 创建或修改 `plugin.ini` 后，可在「设置 → 插件 → 重新载入」立即生效，或在 `%APPDATA%\DeskGlaze\config.ini` 中添加 `plugin=<插件ID>`。
- 默认情况下，插槽内容会出现在顶栏「模块位置」中的 `plugins` 模块所在位置（默认配置位于 `bar_right` 的托盘图标左侧）。

---

## 3. `plugin.ini` 字段规范

文件为 UTF-8（支持带 BOM）的 `key=value` 文本，`#` 开头为注释行。

### 通用元数据字段

| 键 | 必填 | 说明 |
| --- | --- | --- |
| `name` | 建议 | 插件显示名称，最多截取 40 个字符，默认使用插件 ID。 |
| `desc` | 建议 | 插件简介，在未启用时显示于「设置 → 插件」列表。 |
| `place` | 否 | 启用 `slot=tray_child` 时主程序会**强制设为 `bar`**（写 `dock`/`island` 会被忽略并归入顶栏列表）。 |
| `set` | 否 | 标准插件设置项声明（`switch` / `slider` / `choice` / `color` / `text`），可通过 `{@键}` 代入下方 `slot_*` 字段（见第 5 节）。 |

### 插槽专用字段

| 键 | 必填 | 默认值 | 取值 / 约束 | 说明 |
| --- | --- | --- | --- | --- |
| `slot` | **是** | 无 | `tray_child` | 开启声明式托盘子窗口托管。填写其他未知值会在设置页报错 `未知的 slot 类型`。 |
| `slot_class` | **是** | 空 | 最多 256 字符（去除控制字符） | 目标子窗口的 Win32 类名，**忽略 ASCII 大小写精确匹配**。为空时设置页报错 `缺少 slot_class` 且不会激活。 |
| `slot_title` | 否 | 空 | 最多 256 字符（去除控制字符） | 目标子窗口标题，**忽略 ASCII 大小写精确匹配**。留空表示仅按 `slot_class` 匹配。 |
| `slot_classic` | 否 | `auto` | `auto` / `1` / `true` / `0` / `false` | 控制是否在代理 `Shell_TrayWnd` 内创建经典边界层级（`ReBarWindow32 -> MSTaskSwWClass -> MSTaskListWClass`）。只要**任意一个**已启用插槽未显式设为 `0` / `false`，经典层级就会开启（详见第 4 节）。 |
| `slot_max` | 否 | `600` | 有限浮点数，夹紧至 `40`–`1200` | 单个插槽在顶栏预留的最大逻辑宽度（DPI 缩放前像素）。超出时**顶栏占位与裁剪区域 `SetWindowRgn` 会同步限宽**，防止溢出覆盖其他模块。 |
| `slot_seek` | 否 | `0` | `1` / `true` / `0` / `false` | 目标软件会**自己在任务栏里找空位**时开启（如 MangoDisk）。插件显示「未找到」、而软件日志提示找不到任务栏控件或没有空间时，可以试试。 |
| `run` | 否 | 空 | 可执行命令（支持 `{dir}` 与 `{@键}`） | 可选的**一次性**启动命令：仅在插槽配置无误（无 `slot_err`）且插件启用时，于 DeskGlaze 启动、重新载入、启用插件或修改该插件 `set=` 设置项后执行一次（强制 `every=0`）；在 `plugins` 未放入顶栏、未开启 `tray_host` 或全部屏幕全屏时会延后触发。注意 `{@键}` 代入仅过滤引号与控制字符，不会转义 shell 元字符，请勿将不可信输入直接拼进命令行。 |
| `timeout` / `memory` | 否 | `10` / `128` | `1`–`60` 秒 / `16`–`512` MB | 仅在配合 `run=` 时生效（若脚本调用 PowerShell `Add-Type` 等，建议 `memory=384`、`timeout=30`）。 |

### 会被忽略的字段

`slot=tray_child` 属于声明式托管模式，以下普通插件字段不生效，也不会开启周期定时器：
- `every`（未配置 `run=` 时静默归零；配合 `run=` 误填 `every > 0` 会写日志 `声明式插槽仅支持一次性 run=（every=0），已忽略定时周期` 并强制归零）
- `text`、`icon`、`sub`、`value`、`anim`、`cover`、`panel`、`ui`

> 提示：由于鼠标事件直接穿透到原生子窗口处理，插槽区域本身不会触发 DeskGlaze 顶栏的 `Hit::Plug` 点击或菜单；一次性 `run=` 的标准输出不会渲染到顶栏，执行失败（包括启动失败、作业/管道/属性错误、超时或非零退出码）时会记录到 `p.err` 并作为后缀 `· 启动脚本：…` 附加在真实插槽状态后显示，不遮盖 `已托管（XXXpx）`。

---

## 4. 宿主契约（Win32 行为与多插槽共存机制）

如果你同时在开发或适配需要挂靠进 DeskGlaze 的第三方工具，需要了解代理宿主遵循以下契约：

### 4.1 宿主发现与窗口属性
- 当 DeskGlaze 开启「系统 → 接管托盘图标（`tray_host=1`）」时，会在独立托盘线程创建代理 `Shell_TrayWnd` 并维持在 Z 序首位，使 `FindWindowW("Shell_TrayWnd", NULL)` 优先命中它。
- 窗口样式：`WS_POPUP`，扩展样式 `WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE`。
- 高度严格等于顶栏物理内容高度 `bar_h * scale`；宽度为 `anchor + 1`（`TrayNotifyWnd` 占最右 `1 px`）。
- **边界不变量**：代理窗口始终被夹紧在顶栏矩形 `[bar.left, bar.right]` 内（`max_anchor = bar_w - 1`，确保 `h_left + h_w <= bar.right`），避免部分工具把任务栏误判为自动隐藏并给自身加上 `WS_EX_TRANSPARENT` 导致鼠标穿透。

### 4.2 虚拟边界子窗口与固定锚点
- 总是创建 `TrayNotifyWnd`（位置 `(anchor, 0, 1, bar_h)`，位于 Z 序底部）。
- 开启经典层级时额外创建（初始尺寸均为 `(0, 0, anchor, bar_h)`，均带 `WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS` 与 `WS_EX_NOPARENTNOTIFY | WS_EX_TRANSPARENT`，置底）：
  ```text
  Shell_TrayWnd
   ├── TrayNotifyWnd      (x=anchor, w=1)
   └── ReBarWindow32      (x=0, w=anchor)
        └── MSTaskSwWClass   (x=0, w=anchor)
             └── MSTaskListWClass (x=0, w=anchor, WS_VISIBLE)
  ```
- **固定锚点防抖动**：在右区/中区，`anchor` 默认取 `min(bar_w - 1, max(sum_max_px, 960 * scale))` 并带 `64 px` 滞回；托盘图标增减导致 `slot_right` 左右移动时，DeskGlaze **只平移代理 `Shell_TrayWnd` 本身，不改动 `MSTaskSwWClass` 尺寸**，避免工具反复重算或累计收窄。
- 在左区（`slot_right` 较小时），`anchor` 会按 `room_left.max(200 * scale)` 收敛，避免盖住左侧模块。
- **只有当 `anchor`、`bar_h` 或 `classic` 真正变化时**，DeskGlaze 才会重置虚拟边界尺寸。

### 4.3 多插槽枚举、裁剪与重叠处理
- 仅在有启用的插槽且顶栏可见时开启 `250 ms` 定时器，通过 `EnumChildWindows(Shell_TrayWnd, ...)` 枚举所有**可见且宽高大于 0** 的子窗口（自动跳过上述 4 个虚拟边界句柄）。
- 每个窗口归属首个匹配的 `SlotSpec`（先比对 `slot_class`，`slot_title` 非空时再比对标题）。
- 对所有匹配矩形：
  1. 裁剪至 `[0..anchor] × [0..bar_h]`。
  2. 若**不同插件**的匹配矩形相交，标记 `overlap = true`，在状态变化时写入一次诊断日志并在设置页告警（**不会丢弃任何插件**，两者仍同时显示）。
  3. 计算总跨度 `total_px = (max_x - min_x).min(sum_max_px)`，并把所有裁剪矩形再水平收窄至 `[max_x - total_px, max_x]`，保证可见区域与顶栏占位宽度严格一致。
  4. 调用 `CombineRgn(RGN_OR)` 生成精确并集区域并通过 `SetWindowRgn` 应用到代理 `Shell_TrayWnd`——**只有子窗口实际所在矩形可见且接收鼠标，其余区域完全穿透至 DeskGlaze 顶栏**。
- **经典共存建议**：如果要同时挂载两个及以上任务栏工具，请保持 `slot_classic=auto`（或 `1`），并优先使用支持收窄 `MSTaskSwWClass` 且保留他人收窄余量的工具；若两个工具都忽略 `MSTaskSwWClass` 并强制贴在 `TrayNotifyWnd` 紧左侧，受 Win32 UIPI 限制（DeskGlaze 为 `asInvoker`）不会强行挪动提权子窗口，两者会重叠并触发告警。

### 4.4 显隐联动、Z 序与安全退场
- **同步隐藏**：顶栏关闭、全屏窗口、自动隐藏收起、`plugins` 模块移出顶栏、或空间不足被 `arrange()` 丢弃时，代理窗口立即隐藏并停止 `250 ms` 定时器，同时保留 `anchor` / `bar_h` / 边界尺寸与上次测量宽度（防止截断—清空—重新显示的振荡死循环）。
- **Z 序控制**：`raise_bar(bar)` 先检查代理窗口是否已位于顶栏上方；仅在需要时以 `SWP_ASYNCWINDOWPOS` 插入顶栏紧上方（位于已打开的菜单、灵动岛、通知横幅之下），不会压住浮层也不阻塞 UI 线程。
- **避让型工具**：有的工具（如 X-Battery）会避开盖在任务栏上的置顶小窗。启用插槽时，DeskGlaze 会给灵动岛、插件图层和音乐条的窗口底部补一截全透明的高度，让它们高出任务栏 16 像素以上，不再被当成障碍物。其他软件盖在顶栏上的小窗仍可能让这类工具挪位。
- **外挂容器保护**：停用插件或关闭经典模式时，会先检查虚拟容器内是否挂有外部进程的子窗口；若存在则仅 `SW_HIDE` 保留，不递归销毁外部窗口。

---

## 5. 示例配置

### 示例 A：最小插槽插件（以 Argus 为例）

`%APPDATA%\DeskGlaze\plugins\argus\plugin.ini`：

```ini
name=Argus 任务栏监控
desc=在顶栏托管 Argus 原生任务栏监控窗口
place=bar
slot=tray_child
slot_class=ArgusTaskbarMonitor
slot_title=Argus
slot_classic=auto
slot_max=600
```

### 示例 B：带用户可调设置项的通用插槽插件

`Plugin::parse()` 会先解析 `set=`，再将 `{@键}` 代入非 `set` 行，因此可以直接把最大宽度、经典模式、窗口标题暴露到「设置 → 插件」子页面：

```ini
name=通用任务栏监控
desc=托管挂靠到 Shell_TrayWnd 的自定义监控窗口
place=bar
set=cls | 窗口类名 | text MyTaskbarMonitor
set=ttl | 窗口标题（可留空） | text
set=maxw | 最大宽度 | slider 80 800 20 360 px
set=classic | 经典边界模式 | switch 1
slot=tray_child
slot_class={@cls}
slot_title={@ttl}
slot_classic={@classic}
slot_max={@maxw}
```

### 自己找空位的软件（以 MangoDisk 为例）

```ini
name=MangoDisk 状态
desc=把 MangoDisk 的任务栏监控显示在顶栏
place=bar
slot=tray_child
slot_class=MangoDiskTaskbarStatus
slot_seek=1
```

`slot_seek=1` 时：
- 代理窗口里多一个看不见的 1 像素按钮，供这类软件确认任务栏已经就绪。
- 目标窗口出现之前，整段宿主区域都敞开，但压在顶栏下面，不影响点击。同时有别的插槽正在显示时不会敞开。
- 出现之后只保留它所在的区域，左右各多留 6 逻辑像素。软件因任务栏移动而暂时藏起来时，最多保持原样 4 秒。
- 底色和文字颜色由软件自己绘制，DeskGlaze 不会改动。

### 示例 C：多插槽同时启用

只需在 `%APPDATA%\DeskGlaze\plugins\` 下分别建立多个插件目录（例如 `argus\plugin.ini`、`traffic\plugin.ini`）并在「设置 → 插件」里同时打开开关即可。只要两者均遵循经典 `MSTaskSwWClass` 收窄或停靠在互不重叠的区域，它们会并排显示在顶栏 `plugins` 位置并共享精确裁剪区域。

---

## 6. 设置页状态说明对照表

打开「设置 → 插件」时，已启用的插槽插件会显示以下实时状态：

| 显示文案 | 含义与排查方向 |
| --- | --- |
| `未知的 slot 类型` | `slot=` 不是 `tray_child`。 |
| `缺少 slot_class` | 未填写 `slot_class=`（或 `{@键}` 代入后为空）。 |
| `需要开启「系统 → 接管托盘图标」` | `tray_host=0`，DeskGlaze 未接管 `Shell_TrayWnd`。 |
| `需要开启顶栏显示` | 顶栏总开关或主位屏顶栏被关闭。 |
| `需要在「顶栏 → 模块位置」启用「插件」` | `bar_left` / `bar_center` / `bar_right` 中均未包含 `plugins`。 |
| `托盘宿主未就绪` | 代理 `Shell_TrayWnd` 尚未创建或启动失败（如找不到 Explorer 任务栏）。 |
| `顶栏已隐藏（随顶栏同步隐藏）` | 当前处于全屏或顶栏自动隐藏收起状态。 |
| `顶栏空间不足，已暂隐` | 顶栏宽度预算不足，`arrange()` 暂时丢弃了 `plugins` 插槽占位；可调小 `slot_max` 或精简其他顶栏模块。 |
| `等待窗口出现（<类名>）` | 宿主已就绪，但代理 `Shell_TrayWnd` 下暂未发现可见且匹配 `slot_class`（及 `slot_title`）的子窗口。确认目标工具已开启任务栏监控，且是在 DeskGlaze 启动**之后**挂载的。 |
| `已托管（XXXpx）` | 正常工作。 |
| `… · 已限宽` | 目标窗口实际宽度超过 `slot_max`，已按上限裁剪；可调大 `slot_max`。 |
| `… · 检测到与其他插槽窗口重叠` | 至少两个已启用插槽的匹配矩形相交，请检查工具自身的停靠位置或经典收窄兼容性。 |

---

## 7. 常见问题排查

1. **工具开启了任务栏监控，但一直显示「等待窗口出现」**
   - 如果该工具在 DeskGlaze 启动**之前**就已运行，它可能仍挂在 Explorer 的旧 `Shell_TrayWnd` 上，且不会因为 `TaskbarCreated` 自动重新查找宿主（例如 Argus 仅在旧宿主窗口销毁时重查）。将该工具的任务栏监控**关开一次**或重启该工具即可；也可以给该插槽插件配置一次性 `run=` 脚本，在启动时检测到子窗口仍挂在非 DeskGlaze 宿主下时自动协助重挂（注意 DeskGlaze 的 `JobObject` 会结束脚本进程树及普通子启动器，只有由外部服务/计划任务或 WMI `Win32_Process.Create` 拉起的进程才能脱离作业）。
   - 核对 `slot_class`（可用 Spy++、Inspect 或 WinSpy 查看目标子窗口的真实类名）以及 `slot_title` 是否完全一致（留空 `slot_title` 可先排除标题差异）。
2. **显示正常，但鼠标点不到或悬停无反应**
   - 确认目标工具自身未启用鼠标穿透，且 DeskGlaze 日志中无异常重叠。
   - 若把 `plugins` 放到极窄的悬浮顶栏边缘，确认工具自身没有把任务栏误判为自动隐藏状态。
3. **文字与 DeskGlaze 顶栏底色对比度低**
   - 插槽保持被托管窗口原生透明渲染，不加不透明底块也不改系统主题注册表；请在目标工具的配色设置中调整字色或跟随系统深浅色。
4. **插件变更后未生效**
   - 修改 `plugin.ini` 后点「设置 → 插件 → 重新载入」，或重新开关该插件。
   - 如使用 `config.ini` 手工编辑，请在 DeskGlaze 退出状态下修改以免退出时被内存配置覆盖。
5. **停用插槽或退出 DeskGlaze 后，外部监控工具未立即回到原任务栏**
   - 停用最后一个插槽或关闭代理时，DeskGlaze 会尝试将响应正常的外部子窗口通过 `SetParent` 交还给 Explorer 的 `Shell_TrayWnd`。若目标工具以更高权限运行（UIPI 拒绝跨权限 `SetParent`）或未响应消息，系统会阻止交还；此时重开/重挂该工具的任务栏监控即可恢复。
