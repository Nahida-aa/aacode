# t3code 远程接入：配对入口、CLI 与路由优先级

> 这份只记**核实过的事实**，不做取舍。对照对象是 t3code 仓库（本机
> `/home/aa/repos/ade_ls/learn_ls/t3code`，HEAD `fb918734a0`，2026-11-30）。
> 每个结论都给出源码位置，方便复查；用户安装版可能与仓库 HEAD 有版本差，见 §五。

## 一、桌面端配对码 / 二维码的入口

### 1.1 "Create link" 按钮在哪

配对**不是**在 "Network access" 开关旁边生成，而是在同一个
**Settings → Sharing & access** 页面里一个**折叠区块 `Authorized clients`**
的标题右侧：

- 区块渲染：`ConnectionsSettings.tsx:1455-1506`，`FoldedSettingsSection` 的
  `id="authorized-clients"`，默认折叠（`collapsedContent` 只显示最新链接）。
- 标题右侧控件 `AuthorizedClientsHeaderAction` 只在 `canWriteAccess` 为真时渲染
  （`ConnectionsSettings.tsx:1470-1488`），按钮文案是 `Create link`
  （`AuthorizedClientsSettings.tsx:705-712`，`PlusIcon`）；对话框标题才是
  `Create pairing link`（:715）。
- 可见性还受管理策略约束：`managedCapabilityDenial(policy, "remoteClients")`
  命中时按钮换成禁用的 `ManagedControl` 包装（:608、:692-699）。

结论：只看 Network access 开关、不展开 `Authorized clients`，就看不到配对入口；
没有 `access:write` 权限的客户端也看不到该按钮。

### 1.2 二维码如何产生

- 创建成功的回调 `handlePairingLinkCreated` 把 credential 存进
  `createdPairingCredentials` 并记下 `newestPairingLinkId`
  （`ConnectionsSettings.tsx` 中 `handlePairingLinkCreated`）。
- 新链接那一行以 `defaultShareOpen=true` 渲染（`PairingClientsList` 传入
  `sharedPairingLinkId=newestPairingLinkId`），`PairingLinkListRow` 用
  `useState(defaultShareOpen)` 初始化二维码面板（`AuthorizedClientsSettings.tsx:169`）。
- URL 形状：`resolveDesktopPairingUrl` 把 endpoint 的 path 设为 `/pair`，
  credential 放进 fragment（`pairingUrls.ts:3-8`，底层 `setPairingTokenOnUrl`）。
  托管版 `resolveHostedPairingUrl` 要求 `https:` 端点，否则返回 `null`。

### 1.3 Network access 开关做什么

- `handleDesktopServerExposureChange` 调
  `desktopBridge.setServerExposureMode(checked ? "network-accessible" : "local-only")`
  并刷新状态（`ConnectionsSettings.tsx`）。
- 桌面端实现 `DesktopServerExposure.ts:33-34`：`local-only` 绑 `127.0.0.1`，
  `network-accessible` 绑 `0.0.0.0`，并自动从网卡里挑一个非 loopback、
  非 link-local、非 Tailscale 的 IPv4 作为对外广播地址（:70-107、:129-141）。
- 模式持久化后 `requiresRelaunch` 为真时重启后端（:456-459、:562-565）。

## 二、`t3` CLI 与桌面端是分开安装的

- `t3` 是 `apps/server` 包的 bin（`apps/server/package.json:2,10-11`：
  `"name": "t3"`，`"bin": { "t3": "./dist/bin.mjs" }`）。
- 官方安装脚本单独装 CLI：`curl -fsSL https://t3.codes/install.sh | sh`
  （`docs/user/install.md:15`），Windows 用 `install.ps1`；临时试用可 `npx t3@latest`（:23）。
- 桌面端用 Homebrew / winget / scoop / apt 安装（`install.md:49-55`），
  文档没有说这些会装上 `t3` 命令。
- 因此"装了桌面端但系统里没有 `t3`"与文档不矛盾：两套安装路径。

相关命令（`docs/user/cli.md`、`docs/user/remote-access.md`）：
`t3 pair` 生成一次性配对 URL / 二维码，`t3 up --lan` / `t3 serve --lan`
起局域网服务，`t3 auth pairing create` 创建配对码。

## 三、手机端配对入口

- 页面 `Add environment`（`ConnectionsNewRouteScreen.tsx`）：
  - 顶部扫码卡片（:237-243、:306-393），扫二维码后
    `extractPairingUrlFromQrPayload` → `parsePairingUrl` 拆出 host + code（:147-160）；
  - 或手动填 Address + Code（:256-273），Address 占位符 `192.168.1.100:3773`；
  - 提示文案："For machines on your local network or tailnet. The machine keeps
    its own provider credentials."（:288-290）。
- URL 约定在 `features/connection/pairing.ts`：`buildPairingUrl` 把 code 放进
  fragment（`hash`），不是 query；IP 字面量默认 `http://`，域名默认 `https://`。
  `parsePairingUrl` 同时兼容托管版 `app.t3.codes/pair?host=...&token=...`
  和直连版 `#token=...`。
- `t3code://pair?pairingUrl=...` 深链也会被解出配对 URL（`pairing.ts:85` 附近）。

## 四、LAN 与 T3 Connect 的优先级

### 4.1 默认顺序：LAN 优先，relay 兜底

路由类型排序表（`packages/client-runtime/src/connection/routes.ts:157-165`）：

```
loopback: 0, lan: 1, tailnet: 2, vpn: 2, public: 3, ssh: 4, relay: 5
```

`insertRoute` 按这个 rank 把新路由插到第一个 rank 更大的路由之前（:167-176）。
relay（T3 Connect）rank 最大，排最后。

### 4.2 连接时的行为

`driver.ts:80-166` 的 `connectOverRoutes`：

1. 对 `usableRoutes(entry)` 里的所有路由**并行**发探测（`:92`，`ROUTE_CHECK_TIMEOUT_MS=2500`）；
2. 按顺序逐条检查，`raceFirst(检查, 500ms 头启动)`——直连路由有 500ms 抢跑窗口
   （`ROUTE_CHECK_HEAD_START_MS`，:63-65），避免离开 LAN 后还要等满探测超时；
3. 探测回答 "answered" 的路由先尝试连接，成功即返回（:130-132）；
4. 探测 "silent" 的路由延后处理；已有可重试的 transient 错误时不再等待迟迟不答的路由（:144-147）；
5. 所有直连失败后才轮到 relay；relay 拒绝单独记为 `relayRefused`，不会掩盖直连失败原因（:110-116）。

探测内容 `checkDescriptor`：请求 server 的公开 descriptor，比对 `environmentId`
一致才算 answered；不带凭据（`driver.ts:198-219`）。

### 4.3 网络变化与恢复

- 只有 HTTPS 端点或 loopback 的地址被视为 `routeKeepsItsHost`
  （`routes.ts:126`）：普通 HTTP 的 LAN / tailnet 地址在换网络后可能指向别的机器，
  所以其 descriptor 结果不会被长期记住。
- 官方文档 `docs/user/remote-access.md:28-30`：host 可以同时有多条路由
  （LAN / Tailscale / VPN / 公网 / SSH / T3 Connect），会自动学习 LAN 和 Tailscale
  路由、走最快可用的那条，回到家后切回更高优先级路由；可在
  Settings → Environments → Add route 调整顺序或新增路由。
- 诊断 UI 里直连显示 "Direct"、走中继显示 "T3 Connect"
  （`diagnosis.ts:432`）——这是确认实际走哪条路的入口。

### 4.4 与 aacode 的对照（现状）

aacode 当前只有最小版远程：`aacode-server up` 默认绑 `0.0.0.0:19999`，
`--local` 绑 loopback；配对码打印到 server 终端（一次性、10 分钟 TTL），
没有 UI 生成按钮、没有二维码、`aacode-cli` 用 `remote --host --code` 连。
两端尚未实现"多路由 + 自动探测 + 竞速择优"，也没有 T3 Connect 等价物。
相关源码：`packages/apps/server/src/bootstrap.rs:23,133-168`、
`packages/apps/server/src/auth/pairing.rs`、`packages/apps/mobile/README.md`
（移动端仅有骨架）。

## 五、版本差提示

本记录基于仓库 HEAD（2026-11-30）。用户实际安装的桌面端可能更早，
表现为：没有 `Authorized clients` 里的 `Create link`、没有 Network access
开关；这需要用 §一/§二 的源码位置对照本地版本再判断，不能假设文档与安装版一致。
学到了一个教训：**先确认用户用的是哪个产品**（t3code / aacode），
再按该产品源码回答；对照项目的文档不能直接当成用户产品的现状。
