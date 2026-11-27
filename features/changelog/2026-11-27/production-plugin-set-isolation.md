# 生产网关只加载生产插件集：plugins-enabled 软链目录隔离 demo 模块

Commit: 同批 `fix(config)`/`fix(scripts)` 两笔 + 本文件（hash 以 git log 为准）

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
- 评审指出两处待闭环：① fresh checkout 没有 `build/plugins-enabled` 时网关会以零插件静默起（`registry.rs` 对缺失目录仅 warn）；② demo `openrusty-echo@9001..9003.service` 因 `echo_upstream` 未构建而 failed，且 `install-service.sh` 重跑强依赖该 demo 二进制。闭环见下节。

## 跟进（评审后收尾）
### C. `scripts/install-service.sh`：demo echo 改 opt-in + 安装前 dry-run
- `OPENRUSTY_DEMO_ECHO=1` 才安装/启用 `openrusty-echo@.service` 与 `openrusty-echo@9001..9003`；默认（生产）不要求 `echo_upstream` example，网关 unit 不再 `After=/Wants=` echo 实例，并清理旧安装遗留（`disable --now` 实例、删模板 unit、daemon-reload 后 `reset-failed`）。
- 新增步骤 2b：以服务 cwd 跑 `openrusty -t <config>`（解析+校验+编译全部插件），失败即中止；`plugins     0`（空插件集）同样中止并给出 `build-plugins.sh` + 软链启用命令。`-t` 本身对空目录 exit 0（与 server boot 一致），所以空集判定由脚本补上。
- `scripts/build-plugins.sh` 末尾提示：产物目录不是线上加载目录，启用需软链进 `[plugins] dir`。
### D. 本机落地
- 以新脚本重跑 `install-service.sh`（不带 opt-in）：dry-run 通过（1 插件）；3 个 failed echo 实例清除、模板 unit 删除；网关 unit 对齐当前脚本版本（`Requires=openrusty.socket`、`LimitNOFILE=65535`、无 echo 引用），`openrusty.socket` 激活；网关重启一次（上游离线，无真实流量）。
### E. 文案
- `config/openrusty.toml` 注释改指 README 实际小节名「Which plugins the live gateway loads」；README「Run as a service」改为与脚本一致（socket 激活、dry-run 前置、echo opt-in）并补 fresh checkout 说明。

### 跟进验证
- 负向：临时配置指向不存在目录 → 2b 拒绝（exit 1，未触碰 systemd）；`OPENRUSTY_DEMO_ECHO=1` 且缺 example → 第 2 步拒绝。`shellcheck`/`bash -n` 通过。
- 重跑后：`systemctl list-units 'openrusty*'` 仅 `openrusty.service`/`openrusty.socket`（active），`--failed` 为 0；`ss` 显示 `0.0.0.0:8180` 由 systemd 持有、网关接管 fd（LISTEN_FDS）；`status` generation 1（新进程）、plugins 仅 `vllm-kv-scheduler`；`/v1/models` 仍为转发后的 `502 no upstream responded`；journal 无错误。
- 上游 `192.168.31.224` 仍 ARP INCOMPLETE，端到端 vLLM 复验继续挂起。
