# 维护 Starter 的 Concord

上游基线为 [concord-net/concord v0.1.1+3](https://github.com/concord-net/concord/tree/v0.1.1%2B3)。仓库保存了[原始源码归档](concord-0.1.1+3.tar.gz)，[解包脚本](unpack.sh)先验证 SHA-256，复制 Starter 新增的 Rust 模块，再按文件名顺序应用补丁。构建不下载预编译内核。

| 文件 | 用途 |
| --- | --- |
| [memory-rpc.patch](memory-rpc.patch) | 内存 RPC、协议定义和配置保存策略 |
| [src/crates](src/crates) | 与上游工作区同路径的 Rust 源码，包含[测速实现](src/crates/engine/src/engine/measurements.rs)、[测速 RPC](src/crates/api/src/control/measurements.rs) 和[监听事务](src/crates/inbound/src/listeners/transaction.rs) |
| [native.patch](native.patch) | 将新增模块接入出站拨号、流量统计、配置提交、协议注册与快照接口 |
| [starter-desktop.patch](starter-desktop.patch) | 分离完整桌面构建与 Starter 使用的功能，并按特性运行测试 |
| [zz-reuse.patch](zz-reuse.patch) | 统一 `head_probe` 测速底层、暴露 `rule.inspect` / `config.protocolCatalog` / `geo.sites` 与 `--list-geosite` |
| [build-starter.sh](build-starter.sh) | 编译精简桌面版，嵌入 [Info.plist](Info.plist) |
| [STARTER.md](STARTER.md) | 随修改版源码分发的变更和重建说明 |

## 构建

在 Apple Silicon Mac 上准备 Xcode Command Line Tools、Rust 1.100+ 和 CMake。从 Starter 仓库根目录运行 `bash scripts/bundle-macos.sh --debug` 或 `--release`。两种应用构建都使用优化过的独立内核。两个 Cargo 工作区各自使用自己的锁文件。单独构建内核和准备地理数据库用 `bash scripts/prepare-concord.sh`。

## 修改源码

独立新增的模块直接在 [src/crates](src/crates) 下维护。注册接口、更新上游已有文件或修改依赖时，同步更新补丁、锁文件和协议定义。请保留上游的文件加载与启动行为，Starter 的严格提交只走 `config.applyMemory` 和 `engine.startChecked`。

`target/concord-src` 是构建脚本每次同步的临时目录。开发时解包到独立目录，给当前定制版建立一个本地 Git 索引，便于生成下一份补丁。

```sh
bash vendor/concord/unpack.sh target/concord-dev
git -C target/concord-dev init -q
git -C target/concord-dev add .
```

在 `target/concord-dev` 内编辑 Rust 文件。如改动 RPC，更新 `crates/proto/src/registry.rs` 和类型，再生成协议定义。用同一套工具链运行需要的检查。

```sh
(
  cd target/concord-dev
  export RUSTUP_TOOLCHAIN=stable
  cargo run --locked -p xtask -- schema
  cargo fmt --all -- --check
  bash build-starter.sh
)
```

对新增文件先用 `git -C target/concord-dev add -N <路径>`。将改动导出到名称排在现有补丁之后的新文件，用 `git -C target/concord-dev diff` 复核内容。以下文件名仅为示例。

```sh
git -C target/concord-dev diff > vendor/concord/zz-next.patch
bash scripts/prepare-concord.sh
cargo test --locked --lib proxy:: -- --include-ignored --skip can_read_current_network_services
cargo test --locked --bin starter ui::proxy_panel -- --include-ignored
```

更新基线时一起复核上游标签、源码校验值、开发缓存路径、特性依赖和内存接口。将改动日期和重建方法记入 [STARTER.md](STARTER.md)。应用包内的 `concord-source.tar.gz` 必须来自同一份已应用补丁的源码，包含 GPL-3.0-or-later 许可和第三方声明。
