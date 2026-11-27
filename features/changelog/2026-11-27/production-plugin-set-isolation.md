# 生产网关只加载生产插件集：plugins-enabled 软链目录隔离 demo 模块

Commit: (与 config/openrusty.toml 的 plugins.dir 改动同批落盘)

## Context
- 本机（k3as node04）`openrusty.service` 以 tracked 的 `config/openrusty.toml` 运行，原 `plugins.dir = "build/plugins"`；该目录由 `scripts/build-plugins.sh` 全量产出，除 `vllm-kv-scheduler.wasm` 外还有三个 demo 模块（`dynamic-echo` / `dynamic-reverse` / `kv-probe`）。
- 实测故障：`dynamic-echo` 无 `[dynamic]` 段却作为全局插件加载，其 content 阶段 `Decision::Done` 短路**所有**请求——`GET /v1/models` 返回 200 `dynamic-echo`，`POST /v1/chat/completions` 原样回显请求体，上游 vllm 从未被触达（journal 无任何 upstream attempt）。
- `build/*` 被 gitignore，重跑 `build-plugins.sh` 会把 demo 模块带回同一目录，不能靠手工删文件治理。

## Change Summary
### A. 配置：`plugins.dir` → `build/plugins-enabled`（`config/openrusty.toml`）
- `build/plugins` 保持「全量构建产物」语义不变；`build/plugins-enabled/` 只放生产集的软链（`ln -sfn ../plugins/vllm-kv-scheduler.wasm ...`）。加载器 `discover()` 用 `fs::metadata` 跟随软链，无需改代码。
- 配置注释写明两目录分工。
### B. 文档
- README「Run as a service」新增「Which plugins the live gateway loads」：隔离原因 + 启用一个插件的三条命令（mkdir / ln -sfn / reload）。
- `scripts/install-service.sh` 生成的 unit 注释去掉写死的 `"build/plugins"`，改为泛指相对插件目录。

## 验证
- `POST /openrusty/reload` → 200；`/openrusty/status` generation 1→2、`plugins` 仅 `vllm-kv-scheduler`、`uptime_secs` 连续（真热重载，未重启进程）。
- 修复前：`GET /v1/models` → 200 `dynamic-echo`。修复后：`GET /v1/models` / `POST /v1/chat/completions` → `502 no upstream responded`，journal 出现 `retryable upstream failure upstream=vllm peer=192.168.31.224:900x attempt=0..2`，证明请求已进入转发/重试路径。
- 累计 8 次请求后 `status.upstreams[vllm].healthy` 3→0（被动健康检查 `max_fails=3` 生效；未配主动探测时 `active_healthy` 恒为 peer 总数），上游恢复后按 `fail_timeout_s=10` 自动回到 3。
- 剩余阻塞：上游主机 `192.168.31.224` 当前离线（`No route to host`，ARP 失败），真实 vLLM 转发待上游上线后以 `GET /v1/models` 复验。
- 已知遗留（本次未改）：`openrusty-echo@9001..9003.service` 为 demo 上游，二进制 `target/release/examples/echo_upstream` 未构建而 failed（NRestarts=5 后停止重试，网关 unit 的 `Wants=` 不受影响）；下次重跑 `install-service.sh` 前需先 `cargo build --release -p openrusty-server --example echo_upstream`，或从脚本去掉 echo 实例。
