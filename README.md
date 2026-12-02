# 接口调试 · api-tool

一个跑在本机的轻量接口调试工具：单文件前端 + 本地反代，支持浏览器和桌面。无需注册，不上传工作区；只有你发出的接口请求会发送至配置的目标。

![浅色主题](docs/screenshot-light.png)

<details>
<summary>暗色主题</summary>

![暗色主题](docs/screenshot-dark.png)

</details>

## 为什么不用 Postman

| | 本项目 | Postman |
|---|---|---|
| 体积 | 7 MB（桌面版） | 500 MB+ |
| 数据 | 本地 JSON 文件 | 默认上传云端 |
| 登录 / 账号 | 不需要 | 需要 |
| 跨域请求 | 内置本地反代 | 需装桌面版 |
| JWT 过期提醒 | 内置 | 需写脚本 |
| 团队协作 | 导出 JSON 互发 | 工作区同步 |

个人调试场景够用；团队协作、Mock、定时监控这些刻意没做。

## 功能

**请求**
- GET / POST / PUT / PATCH / DELETE / HEAD，Params 与 URL 双向同步，保留同名参数及顺序
- Headers 键值编辑、常用 Header 一键填充、body 支持 JSON / form / raw
- `{{变量}}` 占位符，发送前自动替换
- 超时时间可调，发送中可随时「停止」
- 批量发送：总次数 + 并发数可配，服务端扇出（不受浏览器 6 连接限制），分别统计 2xx / 3xx / 4xx / 5xx 和未收到 HTTP 响应的请求失败，并输出 avg / P95 / max / 墙钟耗时；仅保留最后收到的响应为样本；并发 1 即串行重试，并发 >1 可做并发压测
- 粘贴 cURL 直接导入（地址栏或页面任意处 ⌘V）
- 一键把当前请求复制为 cURL 命令

**响应**
- JSON 折叠树（超大结构按预算截断，不卡界面）
- 树内搜索：命中高亮 + 自动展开所在层级
- 点击任意值「⤓」存为环境变量，登录 token 一键复用
- 响应头表格、下载、复制；二进制响应在 8 MiB 以内可下载原始字节。桌面版对超过 8 MiB 的响应体停止读取，仅保留状态及响应头，不提供不完整下载。批量统计仍计入收到的 HTTP 状态，并单独显示超限次数。
- 两次响应的 JSON 差异对比（按路径列出增 / 删 / 改）
- 重定向后显示最终落点 URL

**集合与环境**
- 分组管理请求，可搜索
- 分组「▶」批量回归：顺序跑完整个分组，按状态码断言，输出汇总表
- 多环境变量，一键切换（开发 / 测试 / 预发…）
- 导出 / 导入集合，兼容 Postman Collection v2 格式
- 历史记录自动去重，可一键清空
- 草稿自动保存，刷新 / 重启不丢

**细节**
- 自动解析 JWT `exp`，过期或 30 分钟内到期时在 Headers 页签标红 / 黄
- 发送前校验请求头字符集（HTTP 头只能是 Latin-1），错误定位到具体字符
- 浅色 / 暗色主题，默认跟随系统
- 快捷键：`⌘↵` 发送、`⌘S` 保存

## 快速开始

### 下载桌面版

从 [GitHub Releases](https://github.com/zhou0928/api-tool/releases/latest) 下载对应平台的安装包，不需要另外安装 Node 或 Rust：

- **macOS（Apple Silicon）**：下载 `.dmg`，打开后将「接口调试」拖到「应用程序」；也可以下载 `.zip` 解压使用。
- **Windows（x64）**：下载并运行 `-setup.exe`。不要从第三方镜像下载或为了运行而关闭系统安全检查。
- 其他平台或架构可以用浏览器版。

### 浏览器版（从源码运行）

```bash
git clone https://github.com/zhou0928/api-tool.git
cd api-tool
node server.mjs          # → http://127.0.0.1:8799
```

需要 Node.js 22 或更新的 LTS 版本，无需安装 npm 依赖。启动后打开 `http://127.0.0.1:8799`。例如调试本机上另一个服务时，把它的完整 URL 填入地址栏，选择 HTTP 方法并点击「发送」。

### 桌面版开发（Tauri）

```bash
cd desktop
npm ci
npm run dev              # 开发模式
npm run deploy           # 构建 + 安装到 /Applications + 重启
```

产物：`desktop/src-tauri/target/release/bundle/macos/接口调试.app`

需要 Rust 工具链和 [Tauri 各平台构建依赖](https://v2.tauri.app/start/prerequisites/)。`npm run deploy` 只适用于 macOS。

## 数据

| 版本 | 位置 |
|---|---|
| 浏览器版 | `./data.json` |
| macOS 桌面版 | `~/Library/Application Support/local.api-tool/data.json` |
| Windows 桌面版 | `%APPDATA%\local.api-tool\data.json` |

- 保存使用临时文件加替换；读取失败时暂停自动保存，不会用空状态覆盖原文件。升级前如需备份，请退出应用后复制 `data.json`。
- 桌面版首次启动以 `data.example.json` 播种，不含任何凭证。开发模式若与 Node 版共用仓库中的 `data.json`，请勿同时编辑；浏览器多标签也以最后一次保存为准。
- `data.json` 是明文本地文件，可能含登录 token；已在 `.gitignore` 中，不要提交或公开分享。

**分享导出**会清空环境变量值、请求体、查询参数值和明文请求头值，移除 URL 中的账号密码和片段；保留分组、请求结构和请求头中的纯变量引用（如 `Bearer {{token}}`）。名称、字段名及 URL 主机和路径仍会导出，分享前请检查其中是否有敏感信息。**原样导出**需输入「确认」，文件可能包含明文凭证，请仅私下保存。

## 安全边界

- 服务仅监听 `127.0.0.1`，校验本机监听端口及请求来源。不要将它转发到公网、局域网或多人共享环境。
- Node 只提供应用页面，不把项目目录或数据文件当作静态资源。导入集合时校验请求结构；运行他人集合前仍须检查目标地址和请求方法。
- 反代不做任何内容落盘，请求与响应只在内存中中转
- 请求头过滤 `Host` / `Origin` / `Referer` / `User-Agent` 等由本机决定的字段

## 自检

```bash
node --test                                      # 保存、导入、代理超时/取消等回归
node server.mjs --selftest                        # 代理往返、来源校验和批量中断
cargo test --locked --manifest-path desktop/src-tauri/Cargo.toml
```

覆盖：状态读写、代理往返、非法请求头拦截、超时中断、主动取消、重定向落点、来源校验、批量并发与整批中断。

桌面版测试还覆盖损坏数据保护和收到响应头后的取消。PR 会在 CI 运行浏览器版和 macOS / Windows 桌面端测试。

## 结构

```
index.html              前端全部逻辑（HTML + CSS + JS 单文件）
server.mjs              浏览器版服务：静态页 + 反代 + 状态持久化
data.example.json       桌面版首次启动种子数据
data.json               本地数据（gitignore）
docs/                   README 截图
desktop/
  src-tauri/src/main.rs 桌面版：axum 同构 API + reqwest 代理 + 毛玻璃窗口
  src-tauri/tauri.conf.json
```

浏览器版与桌面版共用同一份 `index.html`：桌面版在编译期将其嵌入二进制，通过内嵌的 axum 服务提供同等 API。

## 常见问题

**macOS 首次打开提示无法验证开发者**
当前公开安装包未做 Apple 公证。请先确认文件来自本仓库的 GitHub Releases；若系统提供「隐私与安全性 → 仍要打开」，可选择仅对此应用放行。否则用浏览器版，不要关闭系统安全检查。

**发布维护**
安装包版本以 `desktop/src-tauri/tauri.conf.json` 为准；推送对应的 `v<版本>` 标签后，工作流会校验版本、构建安装包，并在 Windows runner 上验证安装与本地服务启动。产物先上传到 Release 草稿，两端产物核对通过后再公开。手动重跑必须指定已存在的同版本标签。

## License

MIT
