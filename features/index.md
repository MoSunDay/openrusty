Commit: 86fac98
# Features Index

## 能力分组
- [代理转发与流式协议](./proxying/index.md) —— 同端口 HTTP/1.1+h2c、WebSocket 透传、SSE、路由超时、连接失败换 peer 重试
- [WASM 插件阶段管线与沙箱](./plugin-pipeline/index.md) —— 8 个 nginx 对齐阶段、Decision 语义、超时/内存收容、fail_open/fail_closed
- WASM 路径性能优化 —— 加载期 `instantiate_pre` + 实例池（`plugins.instance_pool_size`）、阶段间所有权转移、ABI 边界零拷贝削减、per-phase 指标 `openrusty_plugin_phase_seconds`（[changelog 2026-09-26](./changelog/2026-09-26/wasm-perf-optimization.md)）
- [热重载](./hot-reload/index.md) —— SIGHUP / `POST /openrusty/reload`，原子发布、失败整体拒绝、在途请求与状态保留
- [负载均衡与健康检查](./load-balancing/index.md) —— swrr/ip_hash/least_conn、被动健康、故障摘除与恢复
- [vllm-kv-scheduler 亲和调度](./vllm-kv-scheduler/index.md) —— vLLM 风格 KV-cache 亲和：task key 粘滞、最少任务选择、TTL 释放
- 动态 WASM 执行 API —— `[dynamic]` 节启用 `POST /api/v1/dynamic/{name}`：单模块合成管线、stat 驱动换模块即生效（[changelog 2026-09-05](./changelog/2026-09-05/dynamic-wasm-api.md)）
- Upstream TLS —— `[[upstreams]] tls` 节：https 上游（CA/mTLS/SNI，reload 前置校验），mesh mTLS 的出向底座（[changelog 2026-09-05](./changelog/2026-09-05/upstream-tls.md)）
- 生命周期（`-t` 干跑 / 日志轮转 / socket activation 热重启 / 信号语义）—— 详见 [运维与部署](./ops/index.md) 与 [changelog 2026-09-15](./changelog/2026-09-15/lifecycle.md)
- [运维与部署](./ops/index.md) —— `/openrusty/status`、systemd 开机自启、配置加载、三层验证
- 稳定性加固 —— 破坏性端点 loopback-only、`server.max_connections` 准入上限、accept 退避、TLS 握手超时、route timeout 安全缺省、in-flight RAII 释放、client body / response idle 超时（[changelog 2026-11-14](./changelog/2026-11-14/stability-p0-hardening.md)）
- [K8s 三形态](./k8s-forms/index.md) —— sidecar 透明拦截、ingress watch+TLS、egress 三态；iptables-init/inject/chart 部署面

## Changelog
- [changelog](./changelog/)
