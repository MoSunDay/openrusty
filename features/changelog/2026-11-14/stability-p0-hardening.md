# 稳定性 P0：六项阻断级风险修复（管理面/过载/超时/泄漏）

Commit: (working-tree, pre-initial-commit)

## Context
- 四路只读审计（server / proxy / wasm-runtime / 测试运维）判定 go-live 存在 6 个阻断级风险：① `POST /openrusty/shutdown` 无来源限制（可远程关停）；② 无最大连接数 + EMFILE 时 accept 热自旋；③ 上游 TLS 握手无超时、route timeout 缺省即无限；④ per-peer in-flight 在客户端取消时永久泄漏（`least_conn` 随取消累积偏斜）；⑤ 请求体读取无超时（slowloris body）；⑥ 响应流无任何超时（慢上游永久 pin 两侧连接）。
- 本批全部闭环，逐项配回归测试；正确性语义与既有行为（token 可选、reload loopback、优雅停机）保持不变。

## Change Summary
### A. P0.1 管理面关停端点 loopback 化（`app.rs`）
- `shutdown_endpoint` 与 `reload_endpoint` 同款 `ConnectInfo` 守卫：非 loopback 一律 403（有无 token 都是），信号不翻转；模块文档同步。
- `features/ops/index.md` 上线红线补一条：破坏性端点 loopback-only、`[admin] token` 全平面可选、`role = "admin"` 独立 listener 隔离。
### B. P0.2 准入控制：连接上限 + accept 退避（`accept_ctl.rs` 新增 + 三个 accept 循环）
- 新增 `server.max_connections`（默认 10000，0=无限）：`h2c`/`tls`/`transparent` 三个 accept 循环在计数前检查，超限 socket 立即关闭（nginx 式过载保护，不计入 in-flight）；经 `Mount.max_connections`（`listeners::mounts`）从配置穿入。
- accept 错误分级退避（`accept_backoff`）：EMFILE/ENFILE/ENOMEM → warn + sleep 1s；ECONNABORTED → 50ms；其余瞬态维持 debug 日志。EMFILE/ENFILE 在 stable ErrorKind 解码为 Uncategorized，按 raw errno(23/24) 匹配，未引入 libc 依赖。
### C. P0.3 上游 TLS 握手超时 + route timeout 安全缺省
- `tls/connector.rs`：握手纳入既有 `connect_timeout_ms` 预算（TCP dial 与握手各得全窗口），超时返回 `TimedOut`（"TLS handshake to … timed out"）。
- `routes[].timeout_ms` 缺省从 0（无限）改为 60000；显式 `timeout_ms = 0` 仍是无限（逃生口）。`config/openrusty.example.toml` 同步。
### D. P0.4 in-flight RAII 释放（`pipeline_peer.rs`）
- `PeerSlot`（arm/release/Drop）：`pick_peer` 照旧加计数，slot 持 `(health, upstream, addr)` 释放键；正常路径 `release()` 消耗并 dec，客户端取消导致的 future drop 由 Drop 兜底 dec——每 attempt 恰好一次。proxy 尝试循环与 ws 握手循环全部换用（原 `release_peer` 删除，测试改走 slot）。
- 健康注册表跨 reload 存活，slot 按键释放不受 reload 影响；`least_conn` 不再随取消累积偏斜。
### E. P0.5/P0.6 生命周期超时（nginx 对齐）
- `server.client_body_timeout_ms`（默认 60000，0=无限；`client_body_timeout`）：pipeline 第 8 步 `to_bytes` 包 `tokio::time::timeout`，超限 408 + finish_log；413 语义不变。
- `server.response_idle_timeout_ms`（默认 60000，0=无限；`proxy_read_timeout`）：`FilteredBody` 增加每数据帧重置的 idle watchdog（`Pin<Box<Sleep>>`，poll 先查 watchdog），停滞超限按流错误收尾（末块 body_filter + 恰一次 log），返回 `TimedOut`；终结逻辑抽 `finalize()` 供流结束/错误/watchdog/Drop 四路共用。
- 新配置默认值同时是 wasm 侧 `ServerConfig` 字面量的缺省（三处测试构造同步）。

## 验证
- `cargo test --workspace`：**全绿**（server 201 / wasm 91+2 / proxy 83 / k8s、sdk、macros 等全过，0 failed），含新增回归：shutdown loopback 403/200 ×2、`accept_ctl` ×4、over-cap 连接即闭 ×1、TLS 握手超时 ×1、PeerSlot 释放/掉臂/配对 ×3、slowloris 408 ×2、上游停滞截断 ×1。
- `cargo fmt --all --check` 通过；`cargo clippy`（server/proxy/core/wasm，--all-targets）**零新增 warning**（`release_peer` 死码删除、`transparent::serve_listener` 补 `#[allow(clippy::too_many_arguments)]`，与 k8s render 既有惯例一致；余量为预存在）。
- `scripts/integration.sh`：**203/203**（GATE_PORT=18302；本机 18080 被常驻进程占用，脚本头部既有告警所述场景）。
- 行数合规：新增 `accept_ctl.rs` 87 行、`pipeline/body_timeout_tests.rs` 143 行；迭代文件最大 `config.rs` 798 / `app.rs` 703 / `h2c.rs` 582，均 ≤800。
