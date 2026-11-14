# 清偿 clippy 历史债务：workspace `-D warnings` 全绿

Commit: (working-tree, pre-initial-commit)

## Context
- P0 加固批（见 stability-p0-hardening.md）提交时，`cargo clippy --workspace --all-targets -- -D warnings` 尚余 8 条**预存在**告警（全部位于 `openrusty-wasm`，53c2dff 未触碰），构成提交契约中 clippy 门的最后一笔遗留债务。

## Change Summary
- `registry.rs` `memory_slot_bytes`：`((bytes + WASM_PAGE - 1) / WASM_PAGE * WASM_PAGE).min(MAX_SLOT)` → `(bytes.div_ceil(WASM_PAGE) * WASM_PAGE).min(MAX_SLOT)`（manual_div_ceil；数学恒等，且在 usize 上溢边缘更安全）。
- `linker_req.rs` 测试：`&body[..]` 冗余切片（redundant_slicing）×1、`(&*req_meta_payload(...)).is_empty()` 冗余解引用（needless_borrow + explicit_auto_deref）×3，全部改为直接调用。
- 零行为变更：唯一触及库代码的改动是恒等重写；其余均在 `mod tests`。

## 验证
- `cargo clippy --workspace --all-targets -- -D warnings`：exit 0，全绿。
- `cargo fmt --all -- --check`：通过。
- `cargo test --workspace`：612 passed / 0 failed（基线不变）。
- `GATE_PORT=18302 bash scripts/integration.sh`：203/203。
