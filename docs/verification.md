# 如何复查优化结果

[设计说明](optimization.md)的主表使用本地构建 19 对应的复测数据。两阶段都以 0.12.0 正式版（`16a1fa8`）为对照，样本来自临时目录。各用同一份基准程序跑三轮，新旧顺序每轮对调。两个版本的 Cargo 构建目录相互独立，避免相同版本号导致构建缓存混用。

## 怎样核对性能数字

[原始测量表](benchmarks/search-0.12.0-build19.csv)共 264 行数据。第一阶段「搜索优化」覆盖重复名称、连续编号和混合名称三种样本。第二阶段「加入短词学习与分段测速」只复测混合样本。两个阶段的 `report` 首次查询分别加速约 1,060 倍和 946 倍。

要复算主表的 946 倍，在第二阶段筛选「搜索类型」为 `files`、「查询词」为 `report` 的 6 行。分别取「0.12.0」与「工作区」三轮首次查询的中位数，得到 22,904.50 和 24.21 微秒。两数相除约为 946.08。表里的「建索引」是同一轮所有文件查询共用的一次开销，每轮只算一次。

## 在本机复测

```sh
old=$(mktemp -d)
git archive 16a1fa8 | tar -xf - -C "$old"
cp examples/performance.rs "$old/examples/"
cargo build --release --locked --example performance
cargo build --release --locked --example performance --manifest-path "$old/Cargo.toml" --target-dir "$old/target"
before="$old/target/release/examples/performance"
after=target/release/examples/performance
for round in 1 2 3; do
    for mode in '' --unique --mixed; do
        if [ "$round" = 2 ]; then
            "$after" 98000 $mode
            "$before" 98000 $mode
        else
            "$before" 98000 $mode
            "$after" 98000 $mode
        fi
    done
done
```

## 第一阶段的三种样本

| 样本 | 建索引，毫秒 | 常驻 Rust 堆，MiB | 首次 `report-053`，毫秒 |
| --- | ---: | ---: | ---: |
| 每个目录重复文件名 | 96.6 → 116.3 | 15.80 → 15.05 | 8.834 → 0.012 |
| 连续编号 `--unique` | 97.3 → 115.5 | 15.97 → 16.44 | 24.730 → 0.203 |
| 混合名称 `--mixed` | 99.1 → 121.1 | 18.25 → 18.79 | 39.097 → 0.119 |

堆统计来自 Rust 全局分配器，不包含 GPU、系统文件缓存或进程全部驻留内存。文件名分布会影响收益。基准只核对两侧的命中数，另用[独立参考实现](../src/search/index.rs)逐条打分、完整排序，再逐项比较路径及顺序。

第二阶段的文件查询结果见[构建 19 的实测结果](optimization.md#构建-19-的实测结果)。500 个应用的空历史样本中，重复搜 `example` 从 0.149 降到 0.107 毫秒，搜 `应用` 从 0.055 增到 0.060 毫秒。学习结果另外用随机选择记录和界面操作验证。

## 从历史修复到自动化检查

查阅截至 `16a1fa8` 的 43 条提交记录及[发布说明](releases)。下表按可复现的行为归类，未记录的问题、系统权限、真实输入法和全屏切换仍需实机确认。

| 历史线索 | 要守住的行为 | 可搜索的测试名或入口 |
| --- | --- | --- |
| `89bc65c`、0.6.0 | ⌘W、失焦和输入法组字不误退出或写入设置，窗口标记保持无关位 | `command_w_dismisses`、`activation_loss_only_hides`、`composing_text`、`space_flags_are_idempotent` |
| `6a6b3d7`、`3e39185` | 长词不溢出，中文别名、拼写容差和排序边界正确 | `long_atoms_still_require`、`chinese_app_names`、`edits_always_survive`、`file_lookup_matches` |
| `ee9dd5d`、`9ac08cc`、`a6c8d51` | 队列满可重试、图标淘汰符合访问顺序、重扫应用不清空磁盘搜索 | `shared_cache_matches`、`catalog_generations`、`cache_matches_the_last`、`late_app_scan` |
| `abfb85e`、0.6.1 | 版本号正确往返和排序，只在能打断的阶段显示取消，匹配唯一发行包 | `release_tags_round_trip`、`download_status_is_bounded`、`release_selection_requires` |
| 0.6.3、0.9.0 | 操作前复查 PID、启动时间和程序路径，嵌套应用按外层包聚合 | `signal_targets_must`、`reused_pid`、`nested_helpers_share`、`monitor_actions_support_keyboard` |
| 0.7.0、`26b29b5`、`d1d2e44`、`3221f6b` | 区分 Bun 空列表和错误，测试不启存储线程，保留代理环境、更新任务和打开失败提示 | `bun_empty_headers`、`every_section_opens`、`update_commands_keep`、`back_keeps`、`opening_an_application` |
| 0.11.0 | 临时目录不扩大范围、重叠目录不重复返回，正文搜索可中止 | `public_query_scope`、`scoped_queries_override`、`content_batches` |
| 0.12.0 和代理交接 | 防止策略组循环、即时重放不重复记账、单项重测隔离、窄窗口保留单位 | `nested_groups_match`、`immediate_replays`、`service_requests_are_explicit`、`service_status_and_full_latency` |
| 短词学习 | 旧历史可读，启动失败不计票，同词最近 8 次计数，同票取最近，完整名称优先 | `old_counts_survive`、`learning_matches_a_separate`、`learned_winner_survives`、`learning_promotes` |
| 延迟与分段诊断 | 同连接两次 HEAD，TLS 校验、超时与复用失败，切换模式保留独立结果 | `unified_delay_reuses`、`trusted_https`、`partial_response_cannot`、`filtered_latency_probes`、`single_exit_timing` |

[回归样例](../proptest-regressions)保留了 5 组随机测试缩小后的输入。如两个同名节点 ID 以 `00aaa0` 开头，过去标签也完全相同。现在仅在需要时延长显示的 ID。其余样例覆盖 Unicode 前导空白、Bun 错误行、超出有符号范围的 PID 和超大下载计数。

## 检查命令与边界

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets -- --include-ignored
uv run scripts/verify-invariants.py
```

测试需要本地 Concord 和 macOS 环境，参见 [README](../README.md)。完成这轮改动后连续两次全量运行均通过 207 项库测试和 115 项桌面测试，共 322 项。预览目标会再运行同一批桌面测试，统计时只计一次。代理测试使用本机回环和模拟数据。涉及首字节延后到达、服务取消、停用节点和 DNS 计时的四项另跑了 10 轮。

以 `src` 和 `examples` 下所有 Rust 源文件的物理行数计，包含测试、注释、空行和新增文件。0.12.0 为 52,637 行，本轮完成后为 52,402 行，净减 235 行。删掉了整份重复的预览代码，同时加入了索引、代理界面和测试。没有达到整个代码库减半的目标。

[Z3 脚本](../scripts/verify-invariants.py)从 Rust 读取排名常量，对 15 个模型逐个尝试求反例。求解器必须先确认前提有解，再确认结论的否定无解。另有 5 个故意保留的错误模型，必须能重现过早扣除编辑距离、队列拒绝仍递增编号、PID 转换越界、进度乘法溢出和短词同票时选错较旧记录。最后一例中，最新一票记作 `01`，上一次记作 `10`，直接比较数值会选中较早那一票。程序先反转位序再比较。

证明只覆盖脚本列出的公式。例如位图检查单个位置的一步归纳，前 100 名剪枝假定排序键固定且每组至少一项，图标年龄假定访问间隔小于一次完整计数周期。Rust 实现、第三方库和系统行为由性质测试、有限枚举及集成测试分别检查。脚本不构成对整个应用的形式化证明。
