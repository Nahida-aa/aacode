# 消息编辑器浮层菜单定位修复（PopoverMenu）

> 日期：2026-12-02
> 状态：**实施中**
> 问题：点击「变更思考强度」等按钮，菜单看不见（或位置不对）。
> 结论：不是菜单状态问题，是**组件定位方式**与 iced / Zed 的做法有偏差。

## 1. 核实过的四种做法

| 方案 | API | 定位依据 | 视口吸附 | 我们能否用 |
|---|---|---|---|---|
| **iced 官方** `widget::popover` | `popover(base, content).position(...)` | 真实 `content_bounds` | 默认 `snap_within_viewport: true` | **能，推荐** |
| Zed gpui `PopoverMenu` | `.trigger(btn).menu(builder)` | 真实 trigger bounds + `Anchor` | gpui `anchored` 原语 | 不能（非 iced） |
| iced-kit `Layer` | `layer(content, Layer::new().dropdown(...))` | `at` 点 + `ESTIMATED_POPOVER_HEIGHT=120` | 弱（估算） | 能，但引入新 Theme 依赖且定位更粗 |
| gpui-kit `Popover` | `Popover::new(id).trigger(...).content(...)` | `Positioner` + 真实 bounds | `boundary` 约束 | 不能（非 iced） |

权威依据：
- iced：`widget/src/helpers.rs:683`、`widget/src/popover.rs:131/342-363`、`examples/tour/src/main.rs:417`
- Zed：`crates/ui/src/components/popover_menu.rs:169/182`
- iced-kit：`src/widgets/overlay/popover.rs:63`、`src/widgets/overlay/mod.rs:176`
- gpui-kit：`crates/component/src/popover.rs:137/200`

## 2. 我们的偏差

当前 `acp_ui::view`：
- 按钮在消息编辑器 action row 里（`Button::new(label, Some(ToggleThoughtLevelMenu))`）
- 菜单作为独立的 `PopoverMenu::widget()` push 到 `Stack`
- `PopoverMenu::new(self.menu_anchor)` —— 鼠标点击坐标退化成 **1×1 矩形**
- `menu_anchor` 由 `chrome.last_cursor` 经 `set_menu_anchor_from_cursor()` 传入

问题：
1. **没有真实 trigger bounds**：1×1 矩形让 `vertical_placement` / `horizontal_origin` 的判断与实际按钮位置脱节
2. **坐标空间可能不一致**：`last_cursor` 是鼠标窗口坐标，但浮层在 panel 自己的 `Stack` 里布局；panel 是 shrink-wrapped 的，overlay 拿到的 viewport 与 cursor 坐标系未必对齐
3. 与 iced 官方、Zed 的核心差异：**trigger 与浮层分离**

## 3. 修复方案（已调整为：ice GitHub 源 + 官方 popover）

原计划自己移植 iced 官方 popover 到 0.14；用户决定直接把 iced 改成 GitHub 源依赖
（与 gpui 依赖策略一致），用 0.15-dev 的官方 `widget::popover`：

1. **两仓库 iced 换 git 源**（同一 rev `98bd48fe0`，保证 `Element` 类型互通）：
   - aa-stack: `iced` + `iced_test`（monorepo 的 `test` 子 crate）
   - aacode: `iced`（features 取并集）
2. **0.15 API 迁移**：`Widget::overlay` 返回 `Vec<overlay::Element>` 且多 `window: Size` 参数；
   aa_ui_iced 的 3 个自定义 Widget（context_menu / cursor_tooltip / popover_menu）需适配
3. **用官方 `popover(base, popup)` 替换分离式浮层**：
   - `popover(trigger_button, menu_open.then(|| menu.element(theme)))`
   - `.position(Position::Bottom)` + 默认 `snap_within_viewport: true`
   - 真实 `content_bounds` 定位，不再需要 `menu_anchor` / `last_cursor`
4. 保持 `ContextMenu` 的菜单语义（header / selected / end_slot / submenu）不变，只换承载容器

## 4. 分步实施

- [ ] 阶段 A：在 aa_ui_iced 增加 trigger 绑定式 popover（基于 iced `popover` 的思路）
- [ ] 阶段 B：迁移思考强度菜单到新组件，验证定位
- [ ] 阶段 C：迁移其余菜单（模型 / mode / @提及 / overflow / slash）
- [ ] 阶段 D：清理 `menu_anchor` / `last_cursor` 与旧 `PopoverMenu::new(Point)` 路径
- [ ] 阶段 E：测试 + 提交

## 5. 验证标准

- 点击思考强度按钮，菜单出现在按钮正下/正上方，贴边时自动翻转且完整可见
- 点击菜单外区域，菜单关闭（`DismissXxx` 消息正常）
- 再次点击按钮，菜单收起且不改选中值
- `cargo test --workspace` 全绿
