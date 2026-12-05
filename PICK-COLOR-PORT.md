# 取色放大镜移植清单

基线：spicy-main `1a6f6b45`，对照 shorin `4109fc7c`。移植对象是 `16b26ee7` → `c5c36de4` → `774c0265` → `46af9b36` 的最终行为；冻结屏幕是上游已被替换的中间态，不作为独立功能引入。现有 `niri msg pick-color` 与 portal 请求不换协议；上游没有取色专用 KDL action 或默认键位，本阶段不新增。

## 实现与接线

- `src/ui/pick_color_ui.rs` + `src/ui/mod.rs`：移植开关、局部像素缓存、变化检测、滚轮缩放、圆形像素预览、中心像素描边、颜色环、十六进制标签和边缘填色。不将 Cairo/Pango 镜头降级成十字光标。对接本仓库通用纹理与渲染元素，不绑定 GLES；校验 ARGB 上传与 RGBA 读回格式。
- `src/niri.rs`：接入状态、初始化、打开守卫、首帧捕获、帧后刷新与绘制顺序。局部采样必须排除镜头和光标，保留 live scene，而非冻结画面；从 grab 回调只登记刷新或确认请求，不进入渲染。核对锁屏、截图 UI、并发取色及本仓库实际存在的其他模态界面；不要照抄不存在的 screencast picker 方法。
- `src/input/pick_color_grab.rs`、`src/input/mod.rs`：移植滚轮、左键确认、右键取消、Escape 路由与按键配对；让启动取色前已按下的按钮把 release 交回原客户端；取色自身按下的按钮不得把 release 泄漏给客户端。结束后恢复光标并清掉状态。核对锁屏中止和 pending release binds。
- `src/ipc/server.rs` 与 `ScreenshotToNiri::PickColor`：CLI 成功时写入 `#rrggbb` 到用户剪贴板，portal 不写；取消与失败保持原请求返回形态。
- 渲染适配：按现有 GLES/Vulkan 捕获抽象走通上传和读回，核对副 GPU 上的渲染元素导入。Niri scene 元素使用输出变换后的空间，需用截图路径和实际图案测出采样坐标是否一致，不能仅凭 `Transform::Normal` 字样判定旋转错误。测试比例缩放、旋转/翻转、输出边界和跨屏。若确认时缓存缺失或不属于该输出/坐标，在 grab 外针对点击位置取样，不能返回不相干的缓存颜色。

## 验证

- 对照上游 `pick_color_with_magnifier`。spicy 不具备独立的全屏放大镜，不能把关键死锁条件悄悄删掉；用本仓库的测试夹具覆盖 grab 外捕获和渲染可读取 pointer 的约束，并验证放开按钮后才结束 grab。上游全屏放大镜本身不属于这四个提交。
- 加场景验证已知色块的实际 RGB、快速移动后点击、跨输出、fractional scale/transform、先按后启动、右键/Escape 取消、CLI/portal 剪贴板差异。
- 跑 workspace 检查、相关回归测试和 headless/GLES、Vulkan 验证；多 GPU 实机没有跑到则单列未验收，不标为通过。功能分支验收后才合回主线。
