# ABI v2 P0 评审遗留闭环：ReqEdit 双轨移除 + 404 洪水容量实测

Commit: (working-tree, pre-initial-commit)

## Context
- [abi-v2-p0.md](../2026-11-06/abi-v2-p0.md) 评审遗留两条非阻塞跟进，本次闭环：① `log_on_no_route` 默认开启的 404 洪水容量评估；② `take_req_edits`（`session.rs`）消费者决策（消费/设上限/移除）。
- 调查先行：`HostData` 每请求全新构建（`new_host_data` 于每插件懒实例化时调用，Store 随 session 生死；pooling allocator 仅是内存槽池，不跨请求复用实例）——**无跨请求残留/泄漏**；`take_req_edits` 全仓库零调用方；`instance.rs`/`linker_rewrite.rs` 注释声称"转发时重放 edits"已失实（转发实际消费 post-phase ctx）。

## Change Summary
### A. 决策 ②：移除 ReqEdit 双轨（`refactor(wasm)`）
- 证据：无消费者、无泄漏、注释失实、移除同时修复文档缺陷；guest 可观测 ABI 行为不变（imports 语义、返回码、限制全部保持）。
- 删除：`instance.rs` 的 `ReqEdit` 枚举与 `req_edits` 字段、`session.rs` 的 `take_req_edits`、`linker_rewrite.rs` 四处 push 与双 clone、`lib.rs` 导出；`docs/wasm-abi.md` Request rewriting 节删"recorded as edits consumed by the gateway"失实句；单测改为断言 ctx 终态（91+2 通过）。
- 附带收益：每条改写 import 少一次 String clone + Vec push。
### B. 决策 ①：404 洪水容量评估（实测，无需代码防护）
- 方法：release 构建、§98 式无 catch-all 网关（kv-probe、timeout 50ms、`log_level` 默认 warn）、keep-alive 迷你 loadgen（c=50 × 10s，404 记成功）、/proc CPU ticks，三变体同端口串行。
- 结果：CPU 9.6µs/req（`log_on_no_route=false` 快路）→ 52.7µs（true、纯 log 阶段：池化实例化+单次 wasm 调用）→ 58.2µs（插件另做 2 次 host KV 写）；单核 404 天花板 ~104k → ~17k/s；c=50 吞吐 −3.9%/−10.7%，p50 1.13→1.17ms，p99 1.50→2.19→3.65ms；KV 足迹恒定（固定 key+TTL 覆盖写）。
- 结论：默认开启对常规误路由流量安全（远达不到 17k/s/核）；敌意洪水边缘节点设 `log_on_no_route = false` 回快路。记入 [运维红线](../../ops/index.md)。
### C. 环境坑位记录
- trybuild `phase_signature_validation` 本地伪影（cargo rustc 探针 stdin 竞态毒化 `.rustc_info.json`，HEAD 5/5 复现、CI 免疫）记入 README Tests 节。

## 验证
- `cargo test --workspace`：597 passed / 0 failed（`-- --skip phase_signature_validation`，环境伪影见 README）；`cargo clippy --workspace --all-targets` 与 kv-probe（wasm target）工作树 vs HEAD 双树一致零新增；`cargo build --workspace`/release 干净；`cargo fmt --check` 通过。
- `GATE_PORT=18302 scripts/integration.sh`：203/203（ReqEdit 移除后全量 e2e 复跑）。
