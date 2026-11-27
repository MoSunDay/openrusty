Commit: 7fdc55d
# 运维与部署

## 能力概述
- 网关自带管理端点用于观测与触发重载；提供幂等的 systemd 安装脚本（socket activation 热重启，0 拒连）；`openrusty -t` 配置干跑；可选日志文件 + logrotate；配套三层验证手段。

## 触发方式
- 观测：`GET /openrusty/status`（状态 JSON）与 `GET /openrusty/metrics`（Prometheus 指标）。
- 部署：`sudo bash scripts/install-service.sh`（需先构建 `target/release/openrusty`；演示 echo 上游为 opt-in：`OPENRUSTY_DEMO_ECHO=1` 且需 `--example echo_upstream`）。安装前脚本以服务 cwd 跑 `openrusty -t` 干跑，配置/插件编译失败或插件集为空即拒绝，不触碰 systemd。
- 日志：`journalctl -u openrusty`；设 `[server] log_file` 后日志改写文件（journal 不再收录），轮转走 logrotate rename + `systemctl kill -s SIGUSR1 openrusty.service`；停用：`systemctl disable --now openrusty.socket openrusty.service`。
- 干跑：`openrusty -t [CONFIG]`（配置解析 + 校验 + 插件目录全量编译/ABI 预检，打印 listeners/路由/upstream/插件清单；退出码 0/1，不启动服务）。

## 行为与规则
- `/openrusty/status` 返回 JSON：`generation`、`uptime_secs`、`plugins`（每插件错误计数）、`routes` 数、`upstreams`（每 upstream 的 `peers`/`healthy`）。
- `/openrusty/metrics` 返回 Prometheus 文本暴露：`openrusty_requests_total`（route/code）、`openrusty_request_duration_seconds` 直方图、`openrusty_upstream_attempts_total`（upstream/result）、`openrusty_plugin_errors_total`、`openrusty_peer_healthy` gauge、`openrusty_kv_entries` gauge、`openrusty_plugin_phase_seconds{phase}` 直方图（每请求各插件阶段的累计墙钟时间，桶 25µs..1s）。
- 重载触发见 [热重载](../hot-reload/index.md)。
- systemd 单元：
  - `openrusty.service` —— 网关，`WorkingDirectory=/root/openrusty`（配置引用相对插件目录 `build/plugins-enabled`），`ExecStart` 读 `config/openrusty.toml`，`LimitNOFILE=65535`；仅 `OPENRUSTY_DEMO_ECHO=1` 安装时才 `Wants`/`After` 三个 echo 实例，默认生产安装不引用并清理旧安装遗留的 echo 实例；
  - `openrusty-echo@.service` —— （opt-in）模板单元，`%i` 为端口/节点号，实例 `9001`/`9002`/`9003` 作为演示上游；生产上游 `vllm` 不依赖它。
  - `openrusty.socket` —— socket activation 单元：从安装配置的 effective listeners 生成 `ListenStream=`（`Backlog=511`），service `Requires`/`After` 它。重启语义：SIGTERM 排空在途期间 systemd 持 socket、新连接进 backlog，新进程经 `LISTEN_FDS` 继承 fd 立即消费（`listener inherited` 日志），`systemctl restart` **0 拒连**；fd 端口与配置不匹配 = fail-fast（expected vs received）。无 socket 单元时网关照旧自行 bind，两种部署形态共存。
  - 脚本幂等：重复执行会重写单元文件并 restart 全部单元，从而加载新构建的二进制；所有单元 enabled + active，开机自启。
  - 插件目录红线：`build/plugins` 是 `scripts/build-plugins.sh` 的**全量产物目录**（含 demo 插件，`dynamic-echo` 会以 `Decision::Done` 接管所有请求），不得作为线上 `plugins.dir`；`config/openrusty.toml` 指向只含生产集软链的 `build/plugins-enabled`（不入库，无脚本自动创建）。启用插件 = `ln -sfn ../plugins/<name>.wasm build/plugins-enabled/<name>.wasm` + `POST /openrusty/reload`，以 `/openrusty/status` 的 `plugins` 核对。
- 生产上游拓扑：`config/openrusty.toml` 的 upstream `vllm` 指向 node03 llama-server 集群（`192.168.31.224:9001-9003`，一卡一实例 ×3，Qwen3.8-27B-UD-Q4_K_M，`-c 150000 --no-kv-offload`（KV cache 放系统内存，约 5.3GB/实例）、q8_0 KV、MTP 投机解码（`--spec-type draft-mtp`，约 727MiB 显存/卡）），由 node03 上的模板单元 `llama-server@<gpu>:<port>.service` 管理；路由超时 120000ms（V100 生成较慢）。本地 echo 实例仅保留演示用途，生产配置不再引用。
- 配置加载顺序：命令行参数 1 > 环境变量 `OPENRUSTY_CONFIG` > `config/openrusty.toml`；示例见 `config/openrusty.example.toml`。
- 三层验证：`cargo test --workspace`（单元）；`scripts/build-plugins.sh`（插件单测 + wasm 构建）；`scripts/integration.sh`（e2e 演练，203 checks，覆盖代理/流式协议、调度（含不等权 swrr 精确分布、least_conn 并发分布）、热重载、被动+主动健康、retry_on_timeout、收容、路由超时、kv-probe 全阶段、status/metrics 形状（含 `openrusty_plugin_phase_seconds` 指标族、`uptime_secs`）、XFF 合并语义、env 配置启动、并发 reload 竞争、动态 WASM 执行 API、upstream TLS（含 mTLS 双向认证）、host/exact 静态路由、`http1_only` 入站、管线 `resp_body_set` 短路、请求改写（uri/query/header）转发闭环、`respond_redirect` 302 短路保头、无路由 404 的 log 阶段（`log_on_no_route`）、优雅排空 ready 503、`-t` 干跑、日志 reopen、socket activation 压载重启 0 拒连、SIGQUIT 快退、管理面 token 鉴权等）；三层均由 `.github/workflows/ci.yml` 在 CI 中门禁（断言退出码，不断言 check 数）；另有 `k8s-e2e` job 挂入 4 个环境门控演练（cluster-e2e / sidecar-e2e / local-netns / local-egress，托管 runner 上自 SKIP 中性退出，本地具备环境则真跑，用于防门禁与 bash 语法腐化）。

## 信号语义
| 信号 | 行为 |
|------|------|
| HUP | 热重载（配置+插件，原子发布，失败保旧） |
| TERM / INT | 优雅退出：停接入，在途请求按 `shutdown_grace_ms` 排空 |
| QUIT | 快速退出：停接入，跳过排空（在途计为 forced，exit 0） |
| USR1 | 日志 reopen（logrotate rename 后；stdout 模式下忽略，进程不死） |
| USR2 | reserved for binary upgrade（未实现，见 [热重载](../hot-reload/index.md)） |

## 上线红线（部署前必读）
- 插件故障策略 `fail_open` 为默认放行 —— 插件崩溃/超时时请求仍被放行，安全语义依赖 access 阶段显式 `fail_close`。
- `/openrusty/*` 管理端点鉴权为**可选**（`[admin] token`，默认关闭）—— 未配置 token 时仍必须仅绑定内网/回环或由外部防火墙保护；配置后 `status/reload/metrics/shutdown` 要求 Bearer/`X-OpenRusty-Token`，`ready`/`live` 保持开放，token 随文件型 reload 轮换。
- 管理面收敛为三层：破坏性端点 `/openrusty/shutdown`、`/openrusty/reload` 仅接受回环来源（非回环 403，即便未配置 token）；`[admin] token` 覆盖整个管理面；配置独立的 `[[server.listeners]]` 条目（`role = "admin"`）可把管理面隔离到专用 socket（数据面 socket 不再挂 `/openrusty/*`）。
- 静态 TLS 证书在 reload 时不会重读 —— 证书轮换需重启网关（SNI 动态证书除外）。
- upstream TLS 材料按证书文件路径寻址 —— 同路径换发新证书后，reload 沿用旧连接池（旧证书继续生效）；轮换 upstream 证书需更换文件路径再 reload，或重启网关。
- 请求体最大 16MiB 且全程缓冲在内存 —— 大文件场景不适用，需另行限流/隔离部署。
- `log_on_no_route` 默认开启的 404 容量账（实测：release、c=50 keep-alive、kv-probe，2026-11）：无路由 404 的网关 CPU 约 9.6µs/req（关闭时快路）→ 52.7µs（开启、纯 log 阶段：每请求池化实例化+一次 wasm 调用）→ 58.2µs（插件再做 2 次 host KV 写）；单核 404 吞吐天花板约 104k→17k/s，c=50 整体吞吐 −3.9%/−10.7%，p99 1.50→3.65ms。常规误路由流量远达不到该量级，默认开启安全；面向公网、可能遭遇敌意 404 洪水的边缘节点建议 `log_on_no_route = false`（一键回快路）并保持默认 `warn` 日志级别（`info` 下每个 404 多两行日志 I/O）。

## 关键状态与异常
- 状态：各单元 enabled/active；`/openrusty/status` 的 `generation` 与插件错误计数。
- 上游健康：`curl http://192.168.31.224:900x/health` 应返回 `{"status":"ok"}`；`journalctl -u openrusty` 访问日志的 `peer=` 字段可核对请求真实落点（访问日志需 `log_level = "info"`，默认 `warn`）。
- 异常：缺少 release 二进制或 `config/openrusty.toml` 时安装脚本直接报错退出；`openrusty -t` 干跑失败或插件集为空（典型：fresh checkout 尚无 `build/plugins-enabled`）同样拒绝；非 root 执行被拒绝。

## 关联逻辑模块
- [网关请求管线](../../agents/gateway-pipeline/index.md)
