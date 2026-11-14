Commit: abe419f
# 代理转发与流式协议

## 能力概述
- 客户端在同一端口上同时获得 HTTP/1.1 与 h2c（prior-knowledge HTTP/2）服务。
- 请求按路由转发到 upstream；WebSocket 连接端到端透传；SSE 与分块响应逐块流式回传（同时流经插件 `body_filter` 阶段）。
- 转发请求自动追加 `X-Forwarded-For`（保留并合并上游已有值）。
- 上游可选出向 TLS（`[[upstreams]] tls` 节，对齐 nginx `proxy_pass https://` + `proxy_ssl_*`）：peer 连接升级为 TLS，SNI 与证书校验名取 `server_name`（与拨号地址解耦），支持 CA 锚定、mTLS 客户端证书对与 `insecure_skip_verify`（仅开发用）。

## 触发方式
- 任何命中 `[[routes]]` 中 `path_prefix` 的请求；路由按最长前缀匹配，未命中返回 404。
- WebSocket：带 `Upgrade` 头的请求被识别后切换为双向隧道。
- 路由与超时由 `config/openrusty.toml` 的 `[[routes]]`（`path_prefix`/`upstream`/`timeout_ms`）定义。

## 行为与规则
- 生命周期超时：`server.client_body_timeout_ms`（默认 60000，0=禁用）内未读完请求体 → 408；`server.response_idle_timeout_ms`（默认 60000，0=禁用）内无响应数据块 → 流按错误截断；`server.max_connections`（默认 10000，0=无限）超限的连接立即关闭。
- 每条路由可设 `timeout_ms`（整 attempt 超时，缺省 60000，`0` 为禁用）；超时返回 502。路由超时默认**不**触发换 peer 重试（区别于连接级失败），直接返回 502。
- 连接级失败（建连/连接被拒等）会换一个健康 peer 重试，上限为 upstream 的 `retries`；响应一旦开始则不再重试。
- 路由可设 `retry_on_timeout`（默认 `false`）：为 `true` 时，路由超时会在当前 peer 上记录一次失败并换下一个 peer 重试，仍受 upstream `retries` 上限约束。注意重放语义：对推理类 POST 请求，超时重试可能在另一个 peer 上重新执行该请求（双重计算开销），因此默认关闭。
- 建连受 `connect_timeout_ms` 约束。
- 可选主动健康检查：在 `[upstreams.health.active]` 配置（`interval_ms` 默认 1000、`timeout_ms` 默认 1000、`path` 默认 `/`、`unhealthy_threshold` 默认 2、`healthy_threshold` 默认 2），存在该表即启用。探测为对每个 peer 的 `path` 发起短 HTTP GET，非 2xx 计为失败；连续失败 `unhealthy_threshold` 次标记为不健康，连续成功 `healthy_threshold` 次恢复。最终 peer 健康 = 被动失败状态 ∧ 主动探测结果；`/openrusty/status` 按 upstream 报告主动探测状态。
- h2c 与 HTTP/1.1 复用同一监听端口，无需分别配置；`[server] http1_only = true` 可跳过 h2c 探测仅服务 HTTP/1.1（默认 false）。
- 建连（TCP 连接与 TLS 握手各自受全窗口预算）受 `connect_timeout_ms` 约束；池内空闲 keep-alive 连接超过 `pool_idle_timeout_ms`（默认 60000）被回收。
- TLS 上游：证书材料在 boot/reload **发布前**统一构建（`state::build_tls_plans`），坏材料 = reload 整体拒绝、boot fail-fast；TLS 握手失败按连接级错误归类（可换 peer 重试），CA 不匹配时网关回自身 502；https 客户端按 `(peer 地址, TLS 配置键)` 池化，同配置 reload 复用暖池，换信任锚/身份即开新池；ALPN 仅 `http/1.1`，转发的 Host 头保持 peer 地址。注意池键按配置路径：同路径下轮换证书文件**不会**因 reload 生效（需改配置路径或重启）。

## 关键状态与异常
- 状态：路由匹配结果、所选 peer、重试计数。
- 观测：`GET /openrusty/metrics` 暴露 Prometheus 文本格式指标：`openrusty_requests_total{route,code}`、`openrusty_request_duration_seconds`（固定桶覆盖 5ms..120s）、`openrusty_upstream_attempts_total{upstream,result}`、`openrusty_plugin_errors_total{plugin,kind}`、`openrusty_peer_healthy{upstream,addr}`、`openrusty_kv_entries{plugin}`、`openrusty_plugin_phase_seconds{phase}`（插件各阶段每请求累计墙钟时间直方图）。
- 异常：无匹配路由 404；全部 peer 不可用/重试耗尽 → 上游错误；路由超时 → 网关超时错误（默认不换 peer 重试；`retry_on_timeout=true` 时按 `retries` 上限换 peer 重试）；`balancer` 插件未选择时回落到配置的均衡算法。

## 关联逻辑模块
- [网关请求管线](../../agents/gateway-pipeline/index.md)
- [代理与负载均衡](../../agents/proxy/index.md)
