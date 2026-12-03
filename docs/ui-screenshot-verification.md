# UI 截图核对（离屏渲染）

> 目的：**不启动真实窗口**，把任意 iced `Element` 渲染成 PNG，用来肉眼核对尺寸、
> 间距、对齐、着色——尤其是「对着 Zed 调细节」时避免靠猜。也顺带记录纯 SVG
> 字节（如 ACP Registry 品牌图标）怎么单独光栅化核验。
>
> 两条路，按需要选：
>
> | 场景 | 用哪条 | 产物 |
> |---|---|---|
> | 核对整块 UI（设置行、模型选择器、侧边栏……） | **A. `iced_test` headless 快照** | 整帧 PNG |
> | 只核对一段 SVG 字节（下载的注册表图标等） | **B. `resvg` 直接光栅化** | 单个图标 PNG |
>
> 两条都是纯离屏，不依赖显示器 / X11 / `xwd`。

---

## A. `iced_test` headless 快照（整帧 UI）

### 原理

`iced_test::simulator(element)` 用**真实 renderer**把 Element 建成离屏 UI；
`Snapshot::matches_image(path)` 本来是**快照测试**用的——目标 PNG：

- **不存在** → 把当前帧写成 PNG 并返回 `true`（生成 golden）；
- **存在** → 逐像素比对，返回是否一致。

所以「把路径指向一个不存在的文件」= 顺手落盘一张截图。

关键事实（都在 `iced_test/src/simulator.rs`）：

- `snapshot()` 固定按 **`scale_factor = 2.0`** 物理像素渲染（图是 2×）。
- 落盘文件名会被改写成 `{原名}-{renderer}.png`：请求 `tmp/snap_x.png`，实际得到
  `tmp/snap_x-wgpu.png`（`renderer = wgpu`）。
- 还有 `matches_hash(path)`：不存 PNG，只存 SHA-256（适合纯回归、不关心内容）。

### 模板

放进**消费 crate 的 `tests/`**（`iced_test` 是 dev-dependency 才有）。用
`#[ignore]` 标记，平时 `cargo test` 不会跑它：

```rust
// tests/snap_x.rs
//! 临时快照，核对完删掉本文件。运行：
//!   cargo test -p <crate> --test snap_x -- --ignored --nocapture
use aa_ui_iced::{SettingItem, Label, LabelSize};
use aa_theme_iced::Theme;

#[test]
#[ignore]
fn snap() {
    let theme = Theme::dark();          // 业务组件用 aa_theme_iced::Theme 构建
    let colors = theme.colors();

    // 1. 构造要看的 Element（这里是设置里的一行 agent）
    let item: SettingItem<'_, ()> = SettingItem::new(
        "opencode",
        "npx opencode --acp",
        Label::new("ready")
            .size(LabelSize::Small)
            .color(colors.text_muted)
            .into_element(&theme),
    )
    .description_inline()
    .icon(aa_icons::IconName::AcpRegistry);

    // 2. 包一层给个固定宽度，免得按内容撑得忽宽忽窄
    let ui_root = iced::widget::container(item.into_element(&theme))
        .width(iced::Length::Fixed(560.0))
        .padding(16);

    // 3. 离屏渲染 + 落盘
    let mut ui = iced_test::simulator(ui_root);
    let snap = ui.snapshot(&iced::Theme::Dark).unwrap(); // 注意：这里要 iced::Theme
    snap.matches_image("tmp/snap_x.png").unwrap();       // 文件不存在 → 写成 tmp/snap_x-wgpu.png
}
```

跑：

```sh
cargo test -p aa_ui_iced --test snap_x -- --ignored --nocapture
```

然后用文件查看器 / `read` 打开 `tmp/snap_x-wgpu.png` 即可。

### 断言交互（不是只看图）

`Simulator` 除了截图还能模拟交互，写行为测试很好用（无需 golden）：

```rust
let mut ui = iced_test::simulator(row());
assert!(ui.find("会话一").is_ok());           // 找文本/元素
ui.click("会话一").unwrap();                  // 点它
assert_eq!(ui.into_messages().collect::<Vec<_>>(), vec![Message::OpenThread]);
```

`find` / `click` / `typewrite` / `point_at` / `simulate` 见 `iced_test` 文档注释。

### 需要 golden 回归时（可选）

同一个 `snap.matches_image(path)`：第一次跑生成 PNG，之后跑就是**像素比对**。
要把它当正式测试，就把 PNG 提交进仓库、去掉 `#[ignore]`；但注意 2× 渲染 + 字体
hinting 跨机器可能有细微差异，纯回归建议用 `matches_hash` 或只断言 `find`。

---

## B. `resvg` 直接光栅化（纯 SVG 字节）

只想确认「这段 SVG（比如从 ACP Registry 下的品牌图标）渲出来填不填满、居中没、
颜色对不对」时，别绕 iced，直接用本仓库已有的光栅化管线（内部就是 resvg +
tiny-skia，2× 超采样 + 染色）。

**必须放进 `aa_icons` 的单元测试**（`packages/ui/icons/src/lib.rs` 末尾的
`mod tests` 里加一个 `#[test]`），不能放 `tests/` 集成测试：`resvg` / `tiny-skia`
是 `aa_icons` 的**普通依赖**，集成测试是独立 crate、看不到它们；只有 crate 内部的
单元测试才能直接用。

```rust
// packages/ui/icons/src/lib.rs, mod tests 内
#[test]
#[ignore] // 平时不跑，需要看图时手动 --ignored
fn snap_icon() {
    let svg = std::fs::read("/home/aa/repos/ide_ls/aacode/tmp/opencode.svg").unwrap();
    let (w, h, rgba) =
        crate::rasterize_svg_bytes(&svg, 28, [0, 0, 0]).expect("光栅化失败"); // 28 = 14px × 2

    // rgba 是「非预乘」RGBA；tiny-skia 要预乘，且先合到白底方便看边界
    let mut pixmap = resvg::tiny_skia::Pixmap::new(w, h).unwrap();
    let mut data = vec![255u8; rgba.len()];
    for i in 0..(w * h) as usize {
        let a = rgba[i * 4 + 3] as u32;
        for c in 0..3 {
            let fg = rgba[i * 4 + c] as u32;
            data[i * 4 + c] = ((fg * a + 255 * (255 - a)) / 255) as u8; // 白底合成
        }
        data[i * 4 + 3] = 255;
    }
    for i in 0..(w * h) as usize {
        let a = data[i * 4 + 3] as u32;
        for c in 0..3 {
            data[i * 4 + c] = ((data[i * 4 + c] as u32 * a) / 255) as u8; // 再预乘
        }
    }
    pixmap.data_mut().copy_from_slice(&data);
    pixmap.save_png("/home/aa/repos/ide_ls/aacode/tmp/icon.png").unwrap();

    // 顺便量包围盒（实际着色范围），验证「填满方格 / 居中」：
    let (mut minx, mut miny, mut maxx, mut maxy) = (w, h, 0, 0);
    for y in 0..h {
        for x in 0..w {
            if rgba[((y * w + x) * 4 + 3) as usize] > 0 {   // alpha > 0 = 有覆盖
                minx = minx.min(x); miny = miny.min(y);
                maxx = maxx.max(x); maxy = maxy.max(y);
            }
        }
    }
    println!("bbox x[{minx}..{maxx}] y[{miny}..{maxy}] canvas {w}x{h}");
}
```

跑：

```sh
cargo test -p aa_icons --lib --offline snap_icon -- --ignored --nocapture
```

（这段已实测：28×28 的 opencode 图标能正确光栅化并落盘，`bbox` 也能算出居中范围。）

---

## 约定与坑

- **临时 PNG 一律写到仓库根的 `tmp/`**（已被 `.gitignore`）。**不要用系统 `/tmp/`**
  ——它是 tmpfs，曾有残留把内存打满导致 OOM（见根 `AGENTS.md`）。
- **临时快照测试用完就删**：模板 A 的 `tests/snap_x.rs`、模板 B 在 `src/lib.rs`
  `mod tests` 里加的临时 `#[test]`，以及对应 PNG，都别混进提交；除非你明确要留
  golden 回归。
- **两种 `Theme` 别搞混**：构造业务组件用 `aa_theme_iced::Theme`（`theme.colors()`
  等），传 `snapshot()` 的是 `iced::Theme`（`iced::Theme::Dark`）。
- `snapshot()` 参数用 `iced::Theme::Dark`（枚举变体，不是 `::dark()` 函数）。
- 想放大看细节，用任意看图工具或 `PIL` 对大图 `crop` + `NEAREST` 放大，不要重新渲。
- 只核对**单个 widget 的布局**时，给根容器一个固定 `width/height` + `padding`，
  否则 `Length::Fill` 在无界约束下会退化成内容尺寸，看不出真实排布。

---

## 参考

- `iced_test`：`~/.cargo/git/checkouts/iced-*/…/test/src/simulator.rs`
  （`simulator` / `snapshot` / `matches_image` / `matches_hash`）。
- 光栅化（在 **aa-stack** 仓库）：`aa-stack/packages/ui/icons/src/lib.rs`
  （`aa_icons::rasterize_svg_bytes`、`IconName::rasterize_svg`）。
- 实例（同样在 **aa-stack**）：`aa-stack/packages/ui/aa_ui_iced/` 的既有测试用
  `iced_test::simulator` 做交互断言（如 `components/ai/thread_item.rs`、
  `components/ai/model_selector_list_item.rs`）。
