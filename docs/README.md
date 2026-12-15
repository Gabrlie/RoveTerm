# RoveTerm · 文档地图

跨平台智能终端，将本地/SSH 终端、内置 Tailscale 尾网、SFTP 文件与代码编辑、端口转发、服务器监控、加密凭据同步及受策略审批的 AI 运维收进同一原生窗口。从下表进入相关目录，再按该目录的导航找到具体页面。

## 导航

| 用户会怎么说、代码在哪里 | 入口 | 这里决定什么 |
| --- | --- | --- |
| 连接主机、终端、分屏、SFTP、编辑文件、AI 助手、运维总管、同步、自动更新 | [产品](product/README.md) | 应该产生什么结果与产品边界 |
| 插件内核、Profile、事件流、seam、安全模型、术语；`crates/`、`src-tauri/` | [架构](architecture/README.md) | 谁负责、怎样协作与安全红线 |
| 桌面与移动布局、主题令牌、公共组件、样式复用；`ui/src/styles/`、`ui/src/lib/ui/` | [设计](design/README.md) | 视觉规范、样板与组件选择 |
| 具体模块契约：内核、会话、PTY、SSH、文件、凭据库、日志、同步、AI、尾网、运维任务、前端；`crates/rove-*`、`ui/src/lib/` | [子系统](subsystems/README.md) | 单模块的接口、类型、状态与不变量 |
| 本地启动、跨平台构建、Android/iOS、分支、提交、验证取舍、版本号、发布、文档维护、防御性规则；`scripts/`、`.github/` | [工程](engineering/README.md) | 开发、验证、交付与发布约定 |
| 为什么选 Tauri/russh/静态插件/ACP/尾网发现/持久运维任务 | [决策](decisions/README.md) | 难以逆转的设计取舍与重评条件 |
