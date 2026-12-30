# Starter 与 FlClash、v2rayN 的 macOS 代理功能对比

> 下文记录 2026-12-30 的构建 21 对比。构建 22 已加入嵌套和动态策略组、按应用推荐方案、GeoIP、GeoSite、Rule-Set、DNS、线路诊断、批量管理和 Delin 方案切换。最新操作与限制见[代理说明](proxy.md)。

核对范围为 macOS 桌面。

**建议先补线路诊断、节点批量操作和订阅分流兼容性。** 对于「应用 A 用节点 1，应用 B 用节点 2」，Starter 已能为接入代理的新连接分流。下一步值得解决的是如何判断应用有没有接入、某条线路为什么失败，以及导入配置后哪些规则真正生效。这三件事都可以沿用 Concord，暂不开发 TUN。

## 版本与范围

| 对象 | 核对依据 |
| --- | --- |
| Starter 0.11.0 本地开发构建 21 | 本仓库的[代理模块](../src/proxy.rs)、[原生界面](../src/ui/proxy_panel.rs)和[打包脚本](../scripts/prepare-concord.sh)，内置 [Concord v0.1.1+3](https://github.com/concord-net/concord/releases/tag/v0.1.1%2B3) |
| [FlClash v0.9.7](https://github.com/concord-net/FlClash/releases/tag/v0.9.7) | 2026-12-20 发布。同样使用 Concord。FlClash 标签引用的 [Concord 提交](https://api.github.com/repos/concord-net/FlClash/contents/concord?ref=v0.9.7)与 Starter 所用的版本[存在差异](https://github.com/concord-net/concord/compare/75f4014f32e149732979cf167485820199263400...fcd534e14290150415c52bff02509ad330499105) |
| [v2rayN 7.25.6](https://github.com/2dust/v2rayN/releases/tag/7.25.6) | 2026-10-11 发布。以跨平台桌面版和 macOS 分支为准。12 月 29 日发布的 [8.0.7](https://github.com/2dust/v2rayN/releases/tag/8.0.7) 仍属预发布版，其 WebUI、无界面 WebAPI 和订阅更新后自动测试均不计入稳定版差距 |

日期采用 UTC。下表比较可操作的客户端功能。内核接口仅用于评估开发成本，未在三款客户端上做同线路的速度、内存或成功率实测。

## 最影响使用的三个差距

- **线路状态容易误判。** Starter 能测一个地址的延迟，但一次超时既不能证明节点永久失效，也无法解释为什么其他网站能打开。需要把「应用有没有接入」「经过哪个出口」「目标服务是否可用」分开显示。[连接详情](../src/ui/proxy_panel/connections.rs) · [探测设置](../src/proxy/policy.rs#L14-L50) · [FlClash 服务探测](https://github.com/concord-net/FlClash/blob/v0.9.7/lib/core/service_probe.dart#L16-L56)
- **复杂订阅的节点能用，分流可能不同。** 如果配置用 `RULE-SET` 决定哪些站点走海外组，而该组又依赖外部节点提供者，Starter 会跳过这些无法表达的条目。没有其他规则命中时，连接走本地默认出口，初始为直连。导入提示应给出受影响的规则及替代出口。[导入器](../src/proxy/plan.rs#L101-L163) · [默认设置](../src/proxy.rs#L135-L151) · [FlClash 规则类型](https://github.com/concord-net/FlClash/blob/v0.9.7/lib/enum/enum.dart#L564-L601)
- **处理成批异常节点费时。** v2rayN 支持按测试结果清理节点。Starter 可以优先提供失败列表、仅重测失败项和批量停用，保留原节点与应用绑定，降低因短时异常误删的风险。[v2rayN 清理逻辑](https://github.com/2dust/v2rayN/blob/7.25.6/v2rayN/ServiceLib/Handler/ConfigHandler.cs#L1619-L1636) · [Starter 对绑定的保护](../src/proxy/profile.rs#L104-L148)

### 本机验证过的排查盲点

**「实时连接」里没有记录，仍有可能是应用经过了代理，但连接失败。** Starter 对 `connection.watch` [只取一次当前列表，随后取消订阅](../src/proxy/concord.rs#L355-L368)。Concord 对已选定路由、但建立连接失败的请求，只会在[同一条增量事件中报告打开和关闭](https://github.com/concord-net/concord/blob/v0.1.1%2B3/schema/api.json#L4652-L4662)，刷新当前列表无法补回这些记录。内核没有选出路由时，也可能不产生这类事件。

用构建 21 所带的 Concord 做了两组仅限本机的实验。每组重复三次，保持一条正常的回环连接作对照，用临时端口同时读取当前列表和增量事件。Starter 的系统代理全程暂停，未使用真实订阅。

- 正常连接始终可见。模拟本机目标连接超时，三次都从增量事件收到 `timeout`，当前列表均未显示该失败请求。
- 模拟 SOCKS5 节点拒绝协商，三次都从增量事件看到对应出口和 `other`，当前列表同样没有失败请求。HTTP CONNECT 在这两组测试中都先返回 200。这一步只能说明本地入口已响应。
- 因此建议记录最近的失败事件、时间、应用、所选出口和[内核分类](https://github.com/concord-net/concord/blob/v0.1.1%2B3/schema/api.json#L4704-L4731)。对于 `other`，只提供脱敏后的细节，避免猜测故障原因。FlClash 已在[连接详情](https://github.com/concord-net/FlClash/blob/v0.9.7/lib/features/connection/tracker_info_detail.dart#L145-L173)显示失败分类和说明。

## 应用如何接入，走哪个出口

| 场景 | Starter 现状 | 上游参照与差距 |
| --- | --- | --- |
| 按应用指定出口 | **已有**。[应用代理](../src/ui/proxy_panel/apps.rs)识别应用包及包内辅助进程，支持单独暂停、选择节点或组。也能由[系统监控](../src/ui/proxy_panel/host.rs)和[实时连接](../src/ui/proxy_panel/connections.rs)进入 | FlClash 有[进程路径、进程名和入站规则](https://github.com/concord-net/FlClash/blob/v0.9.7/lib/enum/enum.dart#L580-L600)，其[应用访问控制页](https://github.com/concord-net/FlClash/blob/v0.9.7/lib/views/tools.dart#L66-L75)限 Android。v2rayN 可填[进程和出站](https://github.com/2dust/v2rayN/blob/7.25.6/v2rayN/v2rayN.Desktop/Views/RoutingRuleDetailsWindow.axaml#L79-L259)，生成 [sing-box 进程名或路径规则](https://github.com/2dust/v2rayN/blob/7.25.6/v2rayN/ServiceLib/Services/CoreConfig/Singbox/SingboxRoutingService.cs#L456-L499)。Starter 把这些常用操作集中到了应用列表 |
| 识别不到进程 | **已有**。[专用端口](../src/proxy/lan.rs)在规则模式下先于应用路径匹配。手填不同的 HTTP 或 SOCKS5 端口即可区分共用后台进程的客户端 | FlClash 能按[入站端口或名称](https://github.com/concord-net/FlClash/blob/v0.9.7/lib/enum/enum.dart#L580-L585)匹配，v2rayN 有[入站标签](https://github.com/2dust/v2rayN/blob/7.25.6/v2rayN/v2rayN.Desktop/Views/RoutingRuleDetailsWindow.axaml#L146-L177)条件。Starter 把专用端口放在应用编辑页。本机其他程序填入同一端口也走该出口，端口无法证明调用者身份。[共享与专用端口示例](proxy.md#核对分流结果) |
| 系统代理与例外 | **部分支持**。可只开本地端口，或设置系统 HTTP、HTTPS 和 SOCKS，关闭或异常退出时[恢复旧设置](../src/proxy/system.rs)。缺少可编辑的系统绕过列表和 PAC 自动配置 | FlClash [macOS 支持 PAC 和绕过列表](https://github.com/concord-net/FlClash/blob/v0.9.7/plugins/native/rust/src/proxy/macos.rs#L71-L99)。v2rayN 7.25.6 [macOS 支持例外列表，PAC 仅限 Windows](https://github.com/2dust/v2rayN/blob/7.25.6/v2rayN/ServiceLib/Handler/SysProxy/SysProxyHandler.cs#L28-L56)。系统绕过的请求不会出现在 Starter 的连接列表中 |
| 忽略系统代理且不能手填 | **暂不做 TUN**。当前无法强制接管这类流量。应用规则只作用于已进入代理的新连接。[接入说明](proxy.md#让两个应用走不同节点) | [FlClash 桌面 TUN](https://github.com/concord-net/FlClash/blob/v0.9.7/lib/views/config/network.dart#L535-L547) 和 [v2rayN macOS TUN 授权逻辑](https://github.com/2dust/v2rayN/blob/7.25.6/v2rayN/ServiceLib/ViewModels/StatusBarViewModel.cs#L431-L480)提供另一种接入方式。接管流量与识别进程仍是两个问题 |
| 局域网共享 | **已有**。[混合端口](../src/proxy/lan.rs)允许私有 IPv4 网段、要求远端认证。应用专用端口仅监听本机。规则模式下局域网设备共用当前出口 | [FlClash](https://github.com/concord-net/FlClash/blob/v0.9.7/lib/views/config/general.dart#L311-L348) 可设置账号密码，[v2rayN](https://github.com/2dust/v2rayN/blob/7.25.6/v2rayN/v2rayN.Desktop/Views/OptionSettingWindow.axaml#L140-L182) 另有独立局域网端口选项。Starter 使用固定用户名和随机密码，局域网与本机共用主端口 |

## 订阅、节点与分流规则

| 场景 | Starter 现状 | 上游参照与差距 |
| --- | --- | --- |
| 大量节点管理 | **部分支持**。可以[搜索、按延迟排序、对筛选结果测延迟及在组内多选](../src/ui/proxy_panel/lists.rs)，支持[单次导入去重](../src/proxy/subscription.rs#L237-L276) | FlClash 可[多选并移除自定义节点](https://github.com/concord-net/FlClash/blob/v0.9.7/lib/views/profiles/custom/custom_proxies.dart#L241-L266)。v2rayN [节点表格](https://github.com/2dust/v2rayN/blob/7.25.6/v2rayN/v2rayN.Desktop/Views/ProfilesView.axaml#L118-L206)支持多选、移动分组、去重、清理失效项、地区成组、导出分享链接。Starter 缺少这些跨节点操作。该版本[在非 Windows 平台隐藏扫码导入](https://github.com/2dust/v2rayN/blob/7.25.6/v2rayN/v2rayN.Desktop/Views/MainWindow.axaml.cs#L137-L151)，未将其计为 Mac 差距 |
| 订阅更新 | **部分支持**。可导入文件、分享链接和 Base64，查看[用量、到期和更新周期](../src/proxy/source.rs)，[被引用节点消失时拒绝更新](../src/proxy/profile.rs#L104-L148)。请求使用[固定的 Clash.Meta 标识](../src/proxy/subscription.rs#L45-L77) | FlClash 可[自定义配置的更新间隔](https://github.com/concord-net/FlClash/blob/v0.9.7/lib/views/profiles/edit.dart#L336-L359)。v2rayN 可在[每个订阅](https://github.com/2dust/v2rayN/blob/7.25.6/v2rayN/v2rayN.Desktop/Views/SubEditWindow.axaml#L92-L197)设置更多地址、过滤条件、请求标识和请求头，也可[选择经代理更新](https://github.com/2dust/v2rayN/blob/7.25.6/v2rayN/v2rayN.Desktop/Views/MainWindow.axaml#L68-L73)。Starter 仅提供预设周期，缺少多地址、过滤条件和自定义请求参数 |
| 切换整套配置 | **部分支持**。多个订阅共用[一个节点库和一套偏好设置](../src/proxy/profile.rs#L12-L39)。[分流预览](../src/proxy/plan.rs#L165-L210)确认后追加规则，默认出口单独选择 | FlClash 可以[切换当前配置](https://github.com/concord-net/FlClash/blob/v0.9.7/lib/views/profiles/profiles.dart#L255-L270)、[编辑源文件](https://github.com/concord-net/FlClash/blob/v0.9.7/lib/views/profiles/edit.dart#L315-L374)，维护[附加规则、脚本和规则提供者](https://github.com/concord-net/FlClash/blob/v0.9.7/lib/views/profiles/resources.dart#L21-L60)。v2rayN 有[整套配置模板](https://github.com/2dust/v2rayN/blob/7.25.6/v2rayN/v2rayN.Desktop/Views/FullConfigTemplateWindow.axaml)。Starter 缺独立配置切换、本地覆写与最终生效配置预览 |
| 路由与外部规则集 | **部分支持**。可按顺序配置[域名、网段、端口、进程名规则](../src/proxy/policy.rs#L51-L96)。[导入器](../src/proxy/plan.rs#L91-L163)跳过无法表示的项目，部分复杂订阅会丢失分流意图 | FlClash 有 [GeoIP、GeoSite、正则、逻辑条件](https://github.com/concord-net/FlClash/blob/v0.9.7/lib/enum/enum.dart#L564-L601)和[外部提供者更新](https://github.com/concord-net/FlClash/blob/v0.9.7/lib/views/proxies/providers.dart#L31-L77)。v2rayN 支持[按协议、网络和入站设置条件](https://github.com/2dust/v2rayN/blob/7.25.6/v2rayN/v2rayN.Desktop/Views/RoutingRuleDetailsWindow.axaml#L108-L184)及[单独导入规则](https://github.com/2dust/v2rayN/blob/7.25.6/v2rayN/v2rayN.Desktop/Views/RoutingRuleSettingWindow.axaml#L20-L25)。这些是 Starter 的主要兼容性缺口 |
| 策略组和多跳 | **部分支持**。已有[手动、自动测速、故障转移和负载均衡](../src/proxy/policy.rs#L177-L231)，组员限具体节点，自动组采用按需检查和固定的 300 秒间隔 | FlClash 可选 [Smart](https://github.com/concord-net/FlClash/blob/v0.9.7/lib/enum/enum.dart#L53-L86)、[配置组内检测参数](https://github.com/concord-net/FlClash/blob/v0.9.7/lib/views/profiles/custom/group_options.dart#L14-L72)和[前置代理](https://github.com/concord-net/FlClash/blob/v0.9.7/lib/views/profiles/custom/dialers.dart#L15-L56)。v2rayN 可[按订阅筛选组员、设置策略组及代理链](https://github.com/2dust/v2rayN/blob/7.25.6/v2rayN/ServiceLib/ViewModels/AddGroupServerViewModel.cs#L199-L244)。Starter 缺动态组员、嵌套组、逐组检测参数和代理链 |
| DNS 和 Hosts | **缺少界面**。[Starter 生成的配置](../src/proxy/profile.rs#L180-L229)没有用户 DNS 设置，订阅中的 DNS 段也不会自动生效 | FlClash 有[分域名解析策略、备用服务器、Fake-IP](https://github.com/concord-net/FlClash/blob/v0.9.7/lib/views/config/dns.dart#L18-L50)，v2rayN 有[直连、远程、引导 DNS 与 Hosts](https://github.com/2dust/v2rayN/blob/7.25.6/v2rayN/v2rayN.Desktop/Views/DNSSettingWindow.axaml#L60-L390)。可先配置经过内核的解析请求，应用自行解析或绕过代理的 DNS 不在覆盖范围内 |
| 内核及协议 | **单内核**。[九种可手动编辑的协议](../src/proxy/node.rs#L15-L55)与[可导入协议](../src/proxy/subscription.rs#L304-L350)范围不同。例如 WireGuard、Naive 和 MASQUE 可进入校验流程，但没有专用编辑器 | v2rayN 管理 [Xray、mihomo、sing-box 的 macOS 版本](https://github.com/2dust/v2rayN/blob/7.25.6/v2rayN/ServiceLib/Manager/CoreInfoManager.cs#L150-L238)，支持[分别更新内核和地理数据](https://github.com/2dust/v2rayN/blob/7.25.6/v2rayN/ServiceLib/ViewModels/CheckUpdateViewModel.cs#L193-L219)。Starter 随应用更新 Concord，缺少多内核选择和单独更新 |

## 故障排查、统计与迁移

| 场景 | Starter 现状 | 上游参照与差距 |
| --- | --- | --- |
| 节点能否使用 | **部分支持**。已有[批量 URL 延迟测试](../src/proxy/worker.rs#L624-L674)和[单出口上下行测速](../src/proxy/speed.rs)。已[区分超时和其他失败](../src/ui/proxy_panel/lists.rs#L503-L512)，但单个探测站超时无法说明其他目标是否可用 | FlClash 可核对[出口 IP](https://github.com/concord-net/FlClash/blob/v0.9.7/lib/views/dashboard/widgets/current_outbound.dart#L37-L74) 和[具体服务的可用性](https://github.com/concord-net/FlClash/blob/v0.9.7/lib/core/service_probe.dart#L16-L56)。v2rayN 有 [TCP、真实延迟、UDP 和速度测试](https://github.com/2dust/v2rayN/blob/7.25.6/v2rayN/v2rayN.Desktop/Views/ProfilesView.axaml#L136-L149)与[分批测试](https://github.com/2dust/v2rayN/blob/7.25.6/v2rayN/ServiceLib/Services/SpeedtestService.cs#L201-L277)。Starter 缺出口和服务检测、单独的 TCP 与 UDP 测试，以及批量带宽测试 |
| 连接及日志 | **部分支持**。能查看[进程、端口、规则、出口链和流量，断开指定连接](../src/ui/proxy_panel/connections.rs)。当前[只取连接快照](../src/proxy/concord.rs#L355-L368)，内核使用[静默日志](../src/proxy/profile.rs#L213-L227)，缺少日志检索、DNS 查询记录及失败回看 | FlClash 提供[失败分类和说明](https://github.com/concord-net/FlClash/blob/v0.9.7/lib/features/connection/tracker_info_detail.dart#L145-L173)，能查看[请求和 DNS 查询](https://github.com/concord-net/FlClash/blob/v0.9.7/README_zh_CN.md#L27-L35)、[按级别筛选日志](https://github.com/concord-net/FlClash/blob/v0.9.7/lib/views/logs.dart#L43-L56)及[切换节点时自动关闭连接](https://github.com/concord-net/FlClash/blob/v0.9.7/lib/providers/actions/proxies.dart#L258-L285)。v2rayN 有[消息筛选](https://github.com/2dust/v2rayN/blob/7.25.6/v2rayN/ServiceLib/ViewModels/MsgViewModel.cs#L7-L40)，其 [Clash 连接页自动刷新](https://github.com/2dust/v2rayN/blob/7.25.6/v2rayN/ServiceLib/ViewModels/ClashConnectionsViewModel.cs#L122-L147)受 sing-box 运行状态限制 |
| 历史用量 | **已有**。[按日期、进程和节点汇总](../src/proxy/traffic.rs#L17-L56)，保留近 90 天。历史不保存域名，[未识别进程和局域网流量合并显示](../src/proxy/traffic.rs#L330-L346) | FlClash 有[域名维度](https://github.com/concord-net/FlClash/blob/v0.9.7/lib/views/usage/usage.dart#L22-L26)、[日内小时视图](https://github.com/concord-net/FlClash/blob/v0.9.7/lib/views/usage/usage.dart#L148-L162)和[仅统计代理流量](https://github.com/concord-net/FlClash/blob/v0.9.7/lib/views/config/general.dart#L351-L370)。v2rayN 提供[节点今日和累计用量列](https://github.com/2dust/v2rayN/blob/7.25.6/v2rayN/v2rayN.Desktop/Views/ProfilesView.axaml#L299-L318)。建议把域名记录做成可选项 |
| 分享和备份 | **部分支持**。[本地 Clash YAML 和 Starter JSON](../src/proxy/transfer.rs#L21-L52) 都包含明文节点凭据。日常使用的[本地加密库](../src/proxy/vault.rs)与导出文件分开 | [FlClash](https://github.com/concord-net/FlClash/blob/v0.9.7/lib/views/backup_and_restore.dart#L100-L130) 和 [v2rayN](https://github.com/2dust/v2rayN/blob/7.25.6/v2rayN/ServiceLib/ViewModels/BackupAndRestoreViewModel.cs#L54-L114) 都有本地及 WebDAV 备份。Starter 缺远端备份和加密导出。同步前应先解决备份加密 |
| 快捷操作与自动化 | **部分支持**。可用[首页入口](../src/ui/launcher_commands.rs#L127-L183)、[启动器命令和菜单](../src/platform/proxy_menu.rs)，可[随 Starter 开启系统代理](../src/ui/proxy_panel/preferences.rs#L68-L96) | FlClash 有[代理专用全局快捷键](https://github.com/concord-net/FlClash/blob/v0.9.7/lib/views/hotkey.dart#L13-L54)及[按 Wi-Fi 名称暂停](https://github.com/concord-net/FlClash/blob/v0.9.7/lib/providers/state/system.dart#L386-L391)。Starter 还没有这两项。v2rayN 7.25.6 桌面端在 [Windows 分支初始化全局快捷键](https://github.com/2dust/v2rayN/blob/7.25.6/v2rayN/v2rayN.Desktop/Views/MainWindow.axaml.cs#L137-L151)，不将它计入 Mac 对比 |

## 建议开发顺序

1. **先回答「为什么这次没走通」。** 先用 [Concord 增量事件](https://github.com/concord-net/concord/blob/v0.1.1%2B3/schema/api.json#L4824-L4856)保留最近的失败记录，在应用代理页显示最近一次命中的新连接、入口和出口。在节点页提供用户主动触发的出口 IP 与服务检测。日志限量保存在内存中，过滤订阅地址和凭据。可复用 Concord 的 [DNS 查询与日志流](https://github.com/concord-net/concord/blob/v0.1.1%2B3/schema/api.json#L565-L648)及[出口和服务探测](https://github.com/concord-net/concord/blob/v0.1.1%2B3/schema/api.json#L799-L819)。
2. **让失效线路容易处理。** 支持节点多选、仅重测失败项、临时停用和恢复。移除前列出受影响的应用、策略组和默认出口，先让用户指定替代项。已有故障转移组可供需要自动切换的应用选择。
3. **把复杂订阅的实际效果讲清楚。** 先列出每条跳过的规则、原因和最终默认出口，再做规则集更新、动态组、按配置覆写和 DNS 编辑。可先验证[配置预览](https://github.com/concord-net/concord/blob/v0.1.1%2B3/schema/api.json#L178-L190)、[提供者管理](https://github.com/concord-net/concord/blob/v0.1.1%2B3/schema/api.json#L344-L398)和[配置组合](https://github.com/concord-net/concord/blob/v0.1.1%2B3/docs/usage.md#L130-L212)。继续隔离外部脚本、监听器和系统权限。
4. **按实际需求扩展。** 加密迁移、WebDAV、网络切换和专用快捷键可独立安排。持续出现 Concord 无法表示的节点或路由需求时，再评估第二内核。TUN 维持暂缓。
