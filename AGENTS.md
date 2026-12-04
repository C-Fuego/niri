# niri-fork — 把 shorin 的 niri 新功能合进 spicy 分支

本仓库是 niri 的 fork（基于 losnoco 的 `spicy-main`，含 Vulkan/HDR/最小化等），目标是把 SHORiN-KiWATA fork 的各种新功能合并进来。
**最小化采用 shorin 的 in-place placeholder 模型**（最终删掉 spicy 的 on-screen strip）。

## 相邻仓库

- `../smithay-fork/` = Smithay-fork，本仓库的 smithay 依赖通过 `Cargo.toml [patch]` 锁到它的某个 commit（本地 `file://`，发布时换 GitHub URL 并 bump rev）。
- 参考 fork（只读）：`~/Projects/niri`（shorin niri）、`~/Projects/smithay`（shorin smithay，自定义在 `seat-global-filter` 分支）。
- 已挂 remote `shorin` → 上述 shorin 仓库，用于 cherry-pick / fetch。

## 基线

- 本 fork 原上游基线：`5f4469b6`（2026-09-22）；已合入上游 `75db0a3c`（2026-10-25，67 个提交）到分支 `merge/upstream-75db0a3c`。
- 上游 `75db0a3c` 要求 smithay rev `8a270232`；`smithay-fork` 已合到该基线并保留 losnoco 的 HDR/Vulkan/colorop 提交。

## 关键决策

- 最小化走 shorin 的 in-place placeholder 模型（`6d5d55ac` 之后），grid 里 ~15 个最小化格子提交一起引入。
- 正向 merge / cherry-pick shorin 提交，不做整体大 rebase（本仓库有 1.5 万行 Vulkan/HDR）。

## 执行顺序

- 阶段 0（已完成/收尾中）：把本仓库合到上游 `75db0a3c`（分支 `merge/upstream-75db0a3c`）；smithay-fork 合到 `8a270232`。
- 阶段 0.5：smithay-fork 上 cherry-pick shorin 的 `7e4a1bac`（seat 全局过滤）、`4d1469e5`（text-input 跨 seat），然后 bump 本仓库 `[patch]` 的 rev。
- 阶段 1：Agent 座位（niri 侧 P1 核心 seat+IPC、P2 工具链/skill、P3 光标按本仓库 Vulkan/snapshot 渲染栈重写、P4 用户 IME 单独评估可砍）。
- 阶段 2：Grid overview 本体（新文件+配置 → 渲染适配到泛型 `R: NiriRenderer` → 状态机+input 守卫 → 热角/mod-tap/四指/焦点环等）。
- 阶段 3：最小化（shorin in-place placeholder），同时删除 `src/ui/minimized_strip.rs`、`Layout` 的 `minimized` 池、`MinimizedWindows` 配置。

## 常见坑

- smithay 依赖是 git 锁 rev：改了 smithay-fork 必须 commit 并 bump 本仓库 `[patch]` 的 rev。
- 渲染签名是泛型 `R: NiriRenderer` / `NiriCaptureRenderer` + `where`；shorin grid 渲染固定 `GlesRenderer`，移植要补 where。
- `is_minimized` 双定义、`handlers/mod.rs` 双 `set_minimized`（在 workspace 内 vs 外的语义相反）。
- `niri-config/src/misc.rs` 的 `merge_with` 链两段并存；`RenderCtx` 本仓库没有 `intent`；`src/niri.rs` 两仓差 4100+ 行。

## 构建与验证

- `cargo check --workspace --all-targets`
- 先落在 `cargo check --no-default-features`（关相关 feature）下，最后再打开
- `niri-visual-tests` 的 `grid_*_headless` 作为 grid 回归基准

## 工作流（git worktree）

主线：`spicy-main`。每个功能或一组功能单独开 worktree：

1. `git worktree add ../worktrees/<feat>/niri -b feat/<feat> spicy-main`
2. smithay 依赖是 git 锁 rev，不依赖路径，所以 worktree 里直接能编（用同一个 smithay-fork 的 rev）。
3. 复制 `target/` 用 `cp -a --reflink=always`（btrfs 写时复制省空间）。
4. 验收：`cargo check --workspace --all-targets` + headless 测试。
5. 通过 → `git checkout spicy-main && git merge --no-ff feat/<feat>`，再 `git worktree remove ../worktrees/<feat>/niri`；未通过 → 留在 worktree 排查。

## 约定

- cherry-pick 保留原作者与 `Co-Authored-By:`
- 大改动分小步，每步可编译、可回退
