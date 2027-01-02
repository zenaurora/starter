# Starter 使用的 Concord

Starter 于 2027-01-02 修改了 [Concord v0.1.1+3](https://github.com/concord-net/concord/tree/v0.1.1%2B3)。这份修改版沿用 GPL-3.0-or-later，详见同目录的 `LICENSE` 和 `THIRD_PARTY_NOTICES.md`。

## 改动

- `config.applyMemory` 接受 JSON 对象 `profile` 和可选的 `selection`。自包含配置沿用宿主模式的加载和校验流程，成功和拒绝均不保存工作配置、回放正文或回放头。后续选择节点及修改认证信息没有可持久化的回放目标。
- `convert.subscriptionMemory` 和 `ruleSet.dumpMemory` 接受 `data` 字段，内容是原始字节的标准 Base64。结果通过原控制通道返回。Base64 仅用于二进制编码。
- 2027-01-02 增加内存配置事务和 `engine.startChecked`。回退、隔离节点、警告或监听失败时拒绝新配置。Starter 使用的普通 TCP/UDP 代理监听器在提交前完成绑定，未变化的套接字保留。上游文件接口和标准启动路径仍可用。
- 新增 `probe.timing`、`probe.tcp`、`probe.udp` 和 `probe.bandwidth`。计时读取出站拨号记录，延迟握手在写入目标请求前触发。探测连接保留指定出口，测速、出口 IP 和服务探测的连接不进入应用用量账本。
- 新增 `connection.snapshot`。Starter 通过同一条认证通道读取连接、DNS、日志事件与独立请求响应。协议注册和 `schema/api.json` 随源码更新。
- 新增 `rule.inspect`、`config.protocolCatalog`、`geo.sites` 以及只读命令行入口 `--list-geosite`，让 Starter 直接复用 Concord 的权威规则解析、协议字段清单和 `GeoSite.dat` 分类读取，避免两端维护重复解析器。
- 将自动策略组测速（`urltest`）与分段诊断测速（`probe.timing`）的底层 HTTP/1.1 HEAD 与连接复用逻辑统一抽取至 `concord-download::head_probe`。
- 桌面构建增加默认的 `full` 特性，保留原有完整构建。Starter 用 `--no-default-features` 编译，省去 QuickJS、独立运行与文件检查命令、HTTP 控制器，并通过宿主能力关闭 HTTPS 拦截和系统校时。TUN 和 DNS 内核保留。
- 桌面可执行文件嵌入专用的 macOS 标识 `dev.starter.launcher.concord`。Starter 通过私有 Unix 套接字运行独立进程。

## 从应用内的源码重建

在 Apple Silicon Mac 上安装 Xcode Command Line Tools、Rust 1.100 或更新版本和 CMake。将 `concord-source.tar.gz` 解压到空目录后执行以下命令。源码已包含修改、锁文件、构建脚本和专用的 `Info.plist`。

```sh
cd concord
RUSTUP_TOOLCHAIN=stable bash build-starter.sh
```

默认产物为 `target/release/concord`。首次编译需要取得 Cargo 锁定的依赖。Starter 未分发可选的 Tailscale 动态库，缺少 Go 时上游会提示跳过它。
