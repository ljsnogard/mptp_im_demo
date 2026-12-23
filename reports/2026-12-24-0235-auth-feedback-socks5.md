# 认证反馈修复与 SOCKS5 代理支持

日期：2026-12-24
背景：用户反馈登录/注册没有反馈，无法判断是否连上服务器，并要求连接服务器时支持 SOCKS5 代理。

## 根因

- 登录页用户名输入框的灰色 placeholder 写成了 `alice`，容易被误认为已经填入了用户名；
  点击登录后得到“请输入用户名与密码”，提示既不明确指出缺哪一项，也容易让人困惑。
- 连接失败时 worker 先发 `ClientEvent::Error`，紧接着发 `Disconnected`；UI 原来会立刻用
  “连接已断开”覆盖掉具体错误，导致代理/服务器连接失败原因不可见。
- 正在连接时再次点击登录/注册会被 `if connecting { return; }` 静默忽略。
- 密码框没有 `on_submit`，Android 软键盘回车不会提交；登录页底部也没有跟随软键盘留白。

## 修复内容

### 认证与状态反馈

- **移除 `alice` 占位符**：用户名输入框改为“请输入用户名”，密码输入框改为“请输入密码”，
  不再显示任何示例账号。`client_app` 源码/配置中已无 `alice`。
- 校验提示区分缺少项：分别提示“请输入用户名”“请输入密码”“请输入用户名和密码”。
- 状态区按阶段显示“正在连接 …（经 SOCKS5 代理 host:port）…”“已连接服务器，正在登录/注册…”，
  错误/失败统一使用主题的 destructive 红色；连接断开时保留最后一次错误详情，而不是立刻覆盖。
- 正在连接时再次点击登录/注册会提示“正在连接服务器，请稍候…”，不再静默忽略。
- 密码输入框支持 `on_submit`，回车可直接提交登录。
- 登录页使用 `pb_keyboard()` 跟随软键盘留白；认证页和主界面状态栏均按错误状态着色。

### SOCKS5 代理

`im_client` 新增公共 API（向后兼容）：

- `Socks5Proxy`：`new` / `with_auth` / `parse`；支持 `host:port`、`socks5://`、`socks5h://`、
  `user:password@host:port` 与 `[IPv6]:port`。
- `StartOptions`：`StartOptions::new().socks5(proxy)`。
- `start_with_options(server, options)`：可配置启动；原有 `start(server)` 保持等价于默认直连。
- `StartError::InvalidProxy`：代理地址、端口或凭据格式无效时同步返回。

实现细节：

- TCP 建连后先做 RFC 1928 方法协商；可选 RFC 1929 用户名密码认证；随后发送 CONNECT 请求，
  域名目标以 ATYP=0x03 发给代理，由代理解析；完整读取 CONNECT 回复中的绑定地址。
- 支持 IPv4 / IPv6 / 域名的目标编码；SOCKS5 握手与代理连接共用 10 秒建连超时。
- 代理解析/握手错误会以中文错误详情进入 `ClientEvent::Error`，UI 状态区直接展示。

## 验证

- `nsh check`：通过。
- `cargo test -p im_client`：11 个单元测试 + 11 个文档测试全部通过；覆盖代理解析、
  无认证握手、用户名密码握手、IPv4/IPv6/域名编码、非法代理启动校验。
- `cargo test --workspace -- --test-threads=1`：全部通过。
- 桌面端真实 UI：
  - 空用户名/密码点击登录：红色“请输入用户名和密码”；
  - 错误密码登录：红色“错误：登录失败：…401…用户名或密码错误”；
  - 代理不可达：红色“连接 SOCKS5 代理 127.0.0.1:1 失败：拒绝连接 (os error 111)；连接已断开”；
  - 填入本地 SOCKS5 代理 `127.0.0.1:1080` 后成功登录 `alice`，模拟代理日志记录
    `CONNECT 127.0.0.1:7777 atyp=1`。
- Android 模拟器真实 UI：
  - 错误密码登录：红色 401 错误提示；
  - 把服务器设为 `127.0.0.1:7777`、代理设为 `10.0.2.2:1080` 后注册 `carol` 成功，代理日志记录
    `CONNECT 127.0.0.1:7777 atyp=1`。这同时验证了目标域名/地址由代理侧解析、客户端不直连服务器。

## 证据

- 登录页占位符修复：[images/2026-12-24-auth-placeholders.png](images/2026-12-24-auth-placeholders.png)
- 空表单精确校验：[images/2026-12-24-auth-empty-validation.png](images/2026-12-24-auth-empty-validation.png)
- 错误密码红色反馈：[images/2026-12-24-auth-wrong-password.png](images/2026-12-24-auth-wrong-password.png)
- 代理不可达保留原因：[images/2026-12-24-auth-proxy-refused.png](images/2026-12-24-auth-proxy-refused.png)
- 桌面经代理登录成功：[images/2026-12-24-desktop-proxy-login.png](images/2026-12-24-desktop-proxy-login.png)
- Android 错误密码反馈：[images/2026-12-24-android-auth-wrong-password.png](images/2026-12-24-android-auth-wrong-password.png)
- Android 经代理注册成功：[images/2026-12-24-android-proxy-register.png](images/2026-12-24-android-proxy-register.png)

## 已知边界

- 本次使用本地无认证 SOCKS5 模拟代理做 UI 联调；用户名密码认证路径由 `im_client` 单元测试覆盖。
- 代理配置目前保存在登录页输入框，不持久化；重新启动应用需要重新填写。
