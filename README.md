<p align="center">
  <a href="https://www.fnknock.cn/">
    <img src="./assets/fn-knock.webp" alt="fn-knock 敲门" width="860">
  </a>
</p>

<h1 align="center">fn-knock · 敲门</h1>

<p align="center">
  <strong>简体中文</strong> ·
  <a href="./docs/readme/README.en.md">English</a> ·
  <a href="./docs/readme/README.ko.md">한국어</a> ·
  <a href="./docs/readme/README.ja.md">日本語</a>
</p>

<p align="center">
  面向 NAS、软路由与家庭服务器的多平台高性能安全网关
</p>

<p align="center">
  <a href="https://stand-with-ukraine.pp.ua/"><img alt="StandWithUkraine" src="https://raw.githubusercontent.com/vshymanskyy/StandWithUkraine/main/badges/StandWithUkraine.svg"></a>
  <a href="https://www.fnknock.cn/"><img alt="Official Website" src="https://img.shields.io/badge/Install-fnknock.cn-2563eb?style=flat-square"></a>
  <img alt="Rust Core" src="https://img.shields.io/badge/Core-Rust-dea584?style=flat-square&logo=rust&logoColor=white">
  <img alt="Go Gateway" src="https://img.shields.io/badge/Gateway-Go-00add8?style=flat-square&logo=go&logoColor=white">
  <img alt="Vue 3" src="https://img.shields.io/badge/Console-Vue_3-42b883?style=flat-square&logo=vuedotjs&logoColor=white">
  <a href="https://hub.docker.com/r/kcilnk/fn-knock"><img alt="Docker" src="https://img.shields.io/badge/Docker-amd64_%7C_arm64_%7C_armv7-2496ed?style=flat-square&logo=docker&logoColor=white"></a>
  <a href="./LICENSE"><img alt="MIT License" src="https://img.shields.io/badge/License-MIT-111827?style=flat-square"></a>
</p>

<p align="center">
  <a href="https://www.fnknock.cn/">官网</a> ·
  <a href="https://docs.fnknock.cn/">使用文档</a> ·
  <a href="https://www.fnknock.cn/">下载安装</a> ·
  <a href="https://www.fnknock.cn/legal#terms">用户协议</a> ·
  <a href="https://www.fnknock.cn/legal#privacy">隐私政策</a>
</p>

fn-knock 已完成原生化重构，正式运行时采用 **Rust 控制面 + Go 数据面**，内置 SQLite 存储，**不依赖 Node.js，也不需要 Redis**。Node.js 仅用于从源码开发 Vue 前端和编排仓库构建任务。

## 为什么选择 fn-knock

fn-knock 把反向代理、登录鉴权、证书、DDNS、访问控制、WAF、隧道和运行状态集中到一个管理面板中，帮助你更安全、更轻松地把私有服务开放给可信访问者。

| 能力       | 说明                                                                     |
| ---------- | ------------------------------------------------------------------------ |
| 安全网关   | 反向代理、认证前置、访问日志、Host / Path / TCP 映射                     |
| 身份认证   | 密码、TOTP、Passkey、OIDC、LDAP/Active Directory、验证码与精细化认证规则 |
| 域名与证书 | ACME 证书申请、SSL 配置、[实例间证书推送](docs/knock-certificate-push.md)、多服务商 DDNS |
| 主动防护   | IP 白名单、地区可见性、WAF、爬虫拦截、登录退避与限流                     |
| 内网穿透   | Cloudflared、frpc 的配置、启停、日志与状态管理                           |
| 日常运维   | 系统监控、事件审计、在线终端、通知、备份与更新检查                       |
| 多平台交付 | fnOS、OpenWrt、Docker、Windows、macOS、Synology DSM 与通用 Linux         |

Cloudflare Tunnel 手工接入时，请将 Cloudflare 控制台中的 HTTP Service URL 设置为穿透页面显示的专用回源地址：常规部署为 `http://127.0.0.1:17999`，FPK Lite 为 `http://127.0.0.1:18999`（cloudflared 与网关同机运行）。同机多实例可在 fnOS 应用设置或 Docker 环境变量 `FN_KNOCK_CLOUDFLARE_INGRESS_PORT` 中设置独立的回源端口，重启后生效。修改后请同步更新手工隧道的 Service URL，或对托管隧道重新预览并应用。此入口通过 `CF-Connecting-IP` 识别访客；该头缺失、重复或地址无效时返回 HTTP 400，不回退到 XFF 或本机地址。普通网关端口不会信任该请求头。旧配置若指向 `7999` 等普通端口，需要修改回源地址；请勿将专用入口公开转发给其他来源。

Web 终端继续支持管理员显式配置并确认主机指纹的 SSH 目标。完整 FPK、通用 Linux、macOS 与 OpenWrt 还可选择启用本机 PTY；本机终端默认关闭，并始终使用 fn-knock 服务的有效 UID/GID，服务以 root 运行时终端同样拥有 root 权限。FPK Lite、Synology、Docker、Windows 和开发模式不提供本机终端。

> [!WARNING]
> 启用前请核对界面显示的服务身份、Shell 与初始目录。本机终端不会降权、切换用户或通过 localhost SSH；浏览器关闭后会话仍在进程内运行，但 fn-knock 重启会结束会话。完整 FPK 的终端请求只允许通过 `index.cgi` 转发到 `127.0.0.1` 的 Rust 服务，绝不接入飞牛统一网关、Go/gRPC 路由或 WebSocket。

## 架构

```mermaid
flowchart LR
    Visitor["业务访问者"] --> Gateway["Go 网关 · 数据面<br/>默认端口 7999"]
    Admin["管理员浏览器"] --> Entry["管理入口<br/>默认端口 7991"]
    Entry --> Control["Rust 控制面 · Axum<br/>默认端口 7998"]
    Control <-->|"gRPC · 7996"| Gateway
    Control --> Storage[("SQLite")]
    Views["Vue 3 管理端 / 认证端<br/>预编译静态资源"] --> Entry
```

- **Rust 控制面**：管理 API、认证、安全策略、证书、DDNS、隧道与系统运维。
- **Go 数据面**：处理网关监听、反向代理与高并发业务流量。
- **Vue 3 前端**：构建后作为静态资源随安装包或镜像发布，不需要 Node.js 运行时。
- **SQLite 存储**：新部署无需额外维护 Redis 服务。

## 下载与安装

请优先前往 [fn-knock 官网](https://www.fnknock.cn/) 选择设备平台和架构。官网会提供与当前系统匹配的安装包、安装命令及最新使用说明。

| 平台          | 系统 / 架构                     | 下载或安装                                                                                                                                                                                                                                    |
| ------------- | ------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 飞牛 fnOS     | x86_64                          | [下载 FPK](https://get.fnknock.cn/)                                                                                                                                                                                                           |
| 飞牛 fnOS     | ARM64 / aarch64                 | [下载 FPK](https://get.fnknock.cn/?arch=arm64)                                                                                                                                                                                                |
| OpenWrt       | x86_64                          | [APK（25.12+）](https://get.fnknock.cn/?type=apk&arch=x86_64) · [IPK（24.10 / 旧版）](https://get.fnknock.cn/?type=ipk&arch=x86_64)                                                                                                           |
| OpenWrt       | aarch64_cortex-a53              | [APK（25.12+）](https://get.fnknock.cn/?type=apk&arch=aarch64_cortex-a53) · [IPK（24.10 / 旧版）](https://get.fnknock.cn/?type=ipk&arch=aarch64_cortex-a53)                                                                                   |
| OpenWrt       | aarch64_generic                 | [APK（25.12+）](https://get.fnknock.cn/?type=apk&arch=aarch64_generic) · [IPK（24.10 / 旧版）](https://get.fnknock.cn/?type=ipk&arch=aarch64_generic)                                                                                         |
| OpenWrt       | arm_cortex-a7_neon-vfpv4        | [APK（25.12+）](https://get.fnknock.cn/?type=apk&arch=arm_cortex-a7_neon-vfpv4) · [IPK（24.10 / 旧版）](https://get.fnknock.cn/?type=ipk&arch=arm_cortex-a7_neon-vfpv4)                                                                       |
| OpenWrt       | arm_cortex-a5_vfpv4             | [APK（25.12+）](https://get.fnknock.cn/?type=apk&arch=arm_cortex-a5_vfpv4) · [IPK（24.10 / 旧版）](https://get.fnknock.cn/?type=ipk&arch=arm_cortex-a5_vfpv4)                                                                                 |
| Docker        | amd64 / arm64 / armv7           | [Docker Hub](https://hub.docker.com/r/kcilnk/fn-knock) · [部署说明](./deploy/docker/README.md)                                                                                                                                                |
| Windows       | Windows x86_64                  | [下载 EXE](https://get.fnknock.cn/?type=windows&arch=x86_64) · [安装说明](https://www.fnknock.cn/windows)                                                                                                                                     |
| 群晖 Synology | DSM 7.0+ x86_64 / ARMv8 / ARMv7 | [x86_64 SPK](https://get.fnknock.cn/?type=synology&arch=x86_64) · [ARMv8 SPK](https://get.fnknock.cn/?type=synology&arch=armv8) · [ARMv7 SPK](https://get.fnknock.cn/?type=synology&arch=armv7) · [安装说明](https://www.fnknock.cn/synology) |
| Linux         | x86_64 / ARM64 / ARMv7          | [一键安装](https://www.fnknock.cn/linux) · [部署文档](https://docs.fnknock.cn/quick-start/linux-deployment)                                                                                                                                   |
| macOS         | macOS 13+ Intel / Apple Silicon | `curl -fsSL https://cdn.fnknock.cn/macos/install.sh \| sudo bash` · [部署说明](./deploy/macos/README.md)                                                                                                                                      |

OpenWrt 刷机前，请在支持 FRP 完整备份的版本上重新导出 `.knock`，将备份保存在路由器以外。参见[保留配置升级与全新刷机的 LuCI 恢复步骤](./deploy/openwrt/README.md#luci-恢复助手)。

### Moo 应用源

标准版和 Lite 的 amd64 与 arm64 签名安装包可在 [GitHub Releases](https://github.com/kci-lnk/fn-knock-turborepo/releases) 的 Assets 中下载。Lite 安装包文件名以 `fn-knock-lite-` 开头。

根目录的 [moo.json](./moo.json) 按 [Moo 应用源协议](https://github.com/Blue-Mink/moo/blob/main/docs/MOO-PROTOCOL.md) 提供完整版 `fn-knock` 的稳定版 FPK，包含 x86 / ARM64 安装包、SHA-256、体积和更新日志。

在 Moo 的「设置 → 应用源设置 → 添加应用源」中填写：

```text
https://raw.githubusercontent.com/kci-lnk/fn-knock-turborepo/main/moo.json
```

也可以将该地址粘到 Moo 首页搜索框预览。Moo 会按设备架构选包；完整版以 root 运行。Lite 和其他平台的安装包请通过各自的安装渠道获取。

### Docker

```bash
docker pull kcilnk/fn-knock:latest
```

生产环境请按 [Docker Compose 部署说明](./deploy/docker/README.md) 配置端口、数据卷、IPv6 子网和可信代理。

Docker 使用 HOST 网络与 FPK 同机时，先错开管理、认证、后端和代理端口。如果 Docker 已使用 `17999`，可在 fnOS 应用中心打开 FPK 设置，将「Cloudflare Tunnel 本地回源端口」设为空闲的 `27999` 后启动。已有 Docker 隧道可继续使用原地址。如果调整 Docker 实例，在 `.env` 设置 `FN_KNOCK_CLOUDFLARE_INGRESS_PORT=27999`，并确认旧 Compose 文件的 `environment` 包含部署说明中的同名配置。运行 `docker compose up -d` 重建容器。

### Linux

支持 systemd 和 Alpine Linux 使用的 OpenRC。官方一键安装命令：

```bash
wget -qO- https://cdn.fnknock.cn/install.sh | { if [ "$(id -u)" -eq 0 ]; then sh; else sudo sh; fi; }
```

安装完成后打开 `http://<设备 IP>:7991` 设置管理密码。网关业务入口默认为 `7999`。

> [!WARNING]
> 不要把 `7991` 管理端口直接暴露到公网。远程管理请使用 VPN，或配置带 HTTPS 与访问控制的可信反向代理。

### macOS

macOS 13 及以上版本提供 Intel (`amd64`) 和 Apple Silicon (`arm64`) 两个原生 CLI 压缩包，使用 `launchd` 运行：

```bash
curl -fsSL https://cdn.fnknock.cn/macos/install.sh | sudo bash
```

安装后运行 `sudo knock` 管理服务。管理面板默认仅监听 `127.0.0.1:7991`；macOS 版本不支持 iptables 或主机防火墙管理。网页终端支持 SSH 目标，也可在明确确认服务身份风险后启用本机 PTY。当前发行包未经 Apple Developer ID 签名或公证，请通过 Release 中的 `SHA256SUMS` 校验手动下载文件。

## 默认端口

| 端口   | 组件        | 默认用途                    |
| ------ | ----------- | --------------------------- |
| `7991` | 管理入口    | 浏览器访问管理面板          |
| `7999` | Go 网关     | 对外承载代理业务流量        |
| `7998` | Rust 后端   | 内部管理 API                |
| `7997` | 认证服务    | 内部认证页面服务            |
| `7996` | Go 管理接口 | Rust 与 Go 之间的 gRPC 通信 |

具体监听范围会因平台而异，请以对应平台的安装说明为准。

## 供应链与隐私

每次正式发布都会生成可核验的发布元数据：

- Docker 多架构镜像发布 **SBOM** 与最大级别的构建来源信息（provenance）。
- GitHub Release 中的安装包会附带构建来源证明，并提供完整产物清单与 SHA-256。
- [release-manifest.json](https://github.com/kci-lnk/fn-knock-turborepo/releases/latest/download/release-manifest.json) 记录版本、控制 API 版本、源码提交、Go 网关提交、平台、架构、文件大小与摘要。
- [SHA256SUMS](https://github.com/kci-lnk/fn-knock-turborepo/releases/latest/download/SHA256SUMS) 可用于校验 Release 中的下载文件。

安装或使用前，请阅读：

- [用户协议](https://www.fnknock.cn/legal#terms)
- [隐私政策](https://www.fnknock.cn/legal#privacy)
- [第三方开源软件说明](https://www.fnknock.cn/third-party-software)

fn-knock 以自托管为核心。官方隐私政策会区分官网及官方在线服务处理的数据，与部署在你自己设备上的账号、日志、会话和代理业务数据；如果你向他人开放自己的实例，仍应根据实际配置提供独立的隐私告知。

## 从源码开发

### 开发环境

| 工具                              | 用途                                                    |
| --------------------------------- | ------------------------------------------------------- |
| Rust `1.96.0`                     | Rust 控制面与 Windows 原生管理程序                      |
| Go                                | 构建 `Go-Reauth-Proxy` 网关，版本要求以其 `go.mod` 为准 |
| Node.js `^22.22.2 \|\| ^24.15.0 \|\| >=26.0.0` | 仅用于 Vue 前端构建、测试和 Turborepo 任务编排          |
| npm `10.8.2`                      | Workspace 包管理                                        |
| Docker / Buildx                   | 多架构镜像及部分跨平台产物构建                          |

```bash
npm ci
npm run dev
```

质量检查：

```bash
npm run lint
npm run check-types
npm run test
npm run security:audit
```

构建全部工作区：

```bash
npm run build
```

Go 网关源码默认从相邻目录 `../Go-Reauth-Proxy` 读取，也可以通过 `FN_KNOCK_GO_REAUTH_PROXY_DIR` 指定路径。

## 仓库结构

| 路径                      | 说明                                       |
| ------------------------- | ------------------------------------------ |
| `apps/server-admin-rs`    | Rust / Axum 管理后端、认证与控制面         |
| `apps/server-admin-view`  | Vue 3 管理后台                             |
| `apps/server-auth-view`   | Vue 3 认证页面                             |
| `apps/fn-knock-desktop`   | Rust + Win32 Windows 管理程序与 NSIS 配置  |
| `apps/fn-knock`           | 飞牛 fnOS 原生 FPK 适配                    |
| `apps/fn-knock-lite`      | 飞牛 fnOS 非 Root 环境的原生精简 FPK 适配  |
| `apps/fn-knock-synology`  | Synology DSM 7 原生 SPK 适配               |
| `deploy/docker`           | Dockerfile、Compose 与镜像发布配置         |
| `deploy/linux`            | systemd / OpenRC 通用 Linux 安装与管理脚本 |
| `deploy/macos`            | launchd macOS 安装与 `knock` 管理脚本      |
| `deploy/openwrt`          | OpenWrt APK / IPK 与 LuCI 适配             |
| `packages/grpc-contracts` | Rust 控制面与 Go 网关的 gRPC 协议          |
| `packages/*`              | 前端共享组件、API、国际化与工程配置        |

## 常用构建命令

| 命令                                           | 用途                                     |
| ---------------------------------------------- | ---------------------------------------- |
| `npm run fn-knock:build-package`               | 构建 fnOS FPK                            |
| `npm run fn-knock:lite:build-package`          | 构建 fnOS Lite FPK                       |
| `npm run fn-knock:linux:prepare`               | 构建通用 Linux 产物                      |
| `npm run fn-knock:macos:build -- arm64`        | 在当前原生 Mac 构建对应架构压缩包        |
| `npm run fn-knock:openwrt:build`               | 构建 OpenWrt APK 与 IPK                  |
| `npm run fn-knock:spk:build`                   | 构建 Synology SPK                        |
| `npm run fn-knock:docker:build`                | 构建本地 Docker 镜像                     |
| `npm run fn-knock:windows:test`                | 运行 Windows 原生构建检查                |
| `npm run fn-knock:windows:build`               | 构建 Windows x86_64 unsigned NSIS 安装包 |
| `npm run quality:check`                       | 执行完整质量门禁（含发布链路测试）       |
| `npm run a11y:audit`                          | 运行浏览器无障碍检查，需先构建前后端和网关 |
| `npm run fn-knock:release:test`                | 检查打包与发布链路契约，不替代完整质量门禁 |
| `npm run fn-knock:release:preflight -- vX.Y.Z` | 校验版本与发布前置条件                   |
| `npm run release status`                       | 查看当前发布版本状态                     |
| `npm run fn-knock:grpc:sync-go`                | 从共享 proto 重新生成 Go gRPC stub       |
| `npm run fn-knock:grpc:check-go`               | 校验 Go stub 与共享 proto 的协议版本     |

控制 API 版本只在 [`packages/grpc-contracts/proto/fnknock/v1/gateway.proto`](packages/grpc-contracts/proto/fnknock/v1/gateway.proto) 的 `CONTROL_API_VERSION_CURRENT` 定义。升级协议时只修改该枚举值，再运行 `npm run fn-knock:grpc:sync-go`；Rust 服务直接使用生成的 protobuf 枚举，Windows 桌面端、打包脚本和 smoke test 会读取同一 proto，Go 网关使用生成的 `gateway.pb.go`。不要手工维护第二份版本常量。

## 发版流程与必查项

发布新版本时，建议在本仓库和相邻的 `../Go-Reauth-Proxy` 均为干净工作区时运行 `npm run release prepare patch`（也可使用 `minor`、`major` 或明确的 `X.Y.Z`）。该工具会同步两个仓库内的所有产品版本。在本地提交网关版本改动后，将其完整提交 SHA 写入主仓库的 `version.json.gatewayCommit`，再执行 `npm run release check`。发布流水线从这个提交构建网关。工具从上一个版本 Tag 后的提交生成 release notes；Go 仓库位于其他位置时可设置 `FN_KNOCK_GO_REAUTH_PROXY_DIR`。使用 `--dry-run` 可先预览，使用 `--notes-file <path>` 可指定发布说明。发布说明使用中文，并在提交前完成人工编辑。工具不会自动提交、打 Tag 或推送。

> [!IMPORTANT]
> **推送发版 Tag 前，必须对最终待发布内容执行完整 `npm run quality:check` 和[独立的 a11y 检查](#发版前的-a11y-检查)。** 当前 `quality:check` 和 `release.yml` 均未包含 `npm run a11y:audit`。普通 CI 的 `accessibility` 任务只在定时或手动触发时运行。`release prepare` / `release check` 主要检查版本、控制 API 契约和发布元数据；`fn-knock:release:test` 检查打包与发布链路契约，均不等于完整质量门禁。仅通过这些命令、编译成功或部分测试通过，不能作为发版依据。`quality:check` 已包含 `fn-knock:release:test`，无需重复单独运行。

### 为什么曾经反复修复并重跑 CI

- 发版前检查范围小于 CI：原发版说明遗漏完整质量门禁，导致 Rust 单元测试、API 文档断言、任务生命周期等问题直到推 Tag 才暴露。
- API 变更存在多处同步点：`v2.4.9` 删除路由后，测试仍期望 456 个接口，实际为 454；`v2.4.11` 新增接口后，测试仍期望 458 个，实际为 461，同时遗漏 `http3` / `email` 的 Swagger 中文映射。生成 OpenAPI 成功并不代表路由覆盖、中文摘要等测试也通过。
- 普通 CI 的触发方式有空档：当前 `.github/workflows/ci.yml` 不监听普通 `main` push，且定时任务跳过 `quality`。历史成功记录、夜间 CI 成功或推送分支成功，都不能证明当前待发版提交通过了完整质量门禁。
- Release 中质量门禁和耗时的多平台构建并行启动；质量门禁失败后修复并移动 Tag，会让构建重新执行。应在推 Tag 前发现这类确定性问题。

### v2.6.5 发版复盘

- **跳号与中文说明**。这次从 2.6.3 跳过 2.6.4，使用 `npm run release prepare 2.6.5`。下次需要跳号时显式指定目标版本，先用 `--dry-run` 预览。已有人工编辑的说明时用 `--notes-file <path>` 保留原文，核对已撤销的功能没有写入说明。
- **依赖升级会影响首屏体积**。这次 `npm ci` 成功，但审计仍报告 Axios 和 postcss-selector-parser 漏洞。更新后检查各工作区的锁定版本，重新执行 `npm ci`、`npm audit` 和 `npm run frontend:budget`。当时 Axios 1.23.0 使后台和鉴权首页分别超出 Brotli 预算 3.5 KiB 和 3.0 KiB。最终使用审计通过的 1.22.0，并从生产构建移除未使用的 Fetch 备用适配器。后续升级 Axios 或改用 Fetch 时，复核 `packages/frontend-core/src/axios-browser.ts`、请求行为和上传进度。
- **尽早检查源码行数和类型**。这次事件描述文件为 332 行（上限 330），白名单测试为 1348 行（上限 1200）。分别拆出样式函数和存储测试后通过。共享构建代码使用的 `replaceAll` 也曾超出鉴权前端的 TypeScript 目标。可先跑 `npm run source:hotspots` 和 `npm run check-types`，保留原有上限和测试覆盖，修复后再跑完整门禁。
- **预留编译空间**。这次 Rust 增量缓存占用数十 GiB，构建时磁盘一度只剩 4.4 GiB。开始前用 `df -h .` 和 `du -sh apps/server-admin-rs/target/debug/incremental` 检查空间，避免在编译期间清理正在使用的缓存。

### API 改动后的同步顺序

新增、删除或修改接口时，先核对真实路由、类型化契约及中文文档，再生成契约，最后运行测试：

1. 核对 `apps/server-admin-rs/src/app/router.rs` 与 `apps/server-admin-rs/src/infra/openapi_docs.rs` 中的接口数量断言；按实际增删的 path/method 更新，不要仅为消除报错而改数字或删除断言。
2. 为新增路径词补齐 `apps/server-admin-rs/src/infra/openapi_docs/baseline_docs.rs` 的中文映射，检查摘要、描述和响应说明。
3. 运行以下命令，并将生成的 `packages/api-contract/openapi.json` 与 `packages/api-contract/src/schema.d.ts` 一并提交。必须先生成再测试，否则嵌入契约与导出文件的一致性测试会失败。

```bash
npm run api:generate
cargo test --locked --manifest-path apps/server-admin-rs/Cargo.toml --lib openapi -- --test-threads=1
npm run api:check
```

以上是 API 专项检查，不能替代下面的完整发版门禁。修改 proto 时还需先运行 `npm run fn-knock:grpc:sync-go`，同步 Go stub。

### 推送 Tag 前的完整门禁

在版本准备、中文更新说明及生成文件均完成后执行：

```bash
npm ci
npm run release check
npm run quality:check
```

检查工具版本以 `.github/workflows/release.yml` 为准；安全审计需注意 CI 固定的 RustSec 数据库版本。命令必须执行结束且退出码为 0；失败后先修复和复测，不能跳过测试或降低检查要求。期间如果继续修改源码、版本、依赖或生成文件，须重新验证最终内容，不能沿用修改前的结果。

### 发版前的 a11y 检查

从仓库根目录执行。先完成上面的依赖安装和版本检查，确认 Go 网关工作区干净，且 HEAD 与 `version.json.gatewayCommit` 一致。下面的命令按普通 CI 的方式构建待发布版本并启动本地检查。Linux 环境缺少浏览器系统依赖时，使用 `npx playwright install --with-deps chromium`。

```bash
(
  set -eu
  gateway_dir="${FN_KNOCK_GO_REAUTH_PROXY_DIR:-../Go-Reauth-Proxy}"
  version="$(node -p 'require("./version.json").version')"
  sha="$(node -p 'require("./version.json").gatewayCommit')"
  test "$(git -C "$gateway_dir" rev-parse HEAD)" = "$sha"
  test -z "$(git -C "$gateway_dir" status --porcelain)"

  npx playwright install chromium
  npx turbo run build --filter=server-admin-view --filter=server-auth-view
  npm run runtime:build
  audit_dir="$(mktemp -d /tmp/fn-knock-a11y.XXXXXXXX)"
  trap 'rm -rf "$audit_dir"' EXIT
  go -C "$gateway_dir" build -trimpath \
    -ldflags "-s -w -X go-reauth-proxy/pkg/version.Version=$version -X go-reauth-proxy/pkg/version.Commit=$sha" \
    -o "$audit_dir/go-reauth-proxy" ./cmd/server

  unset FN_KNOCK_A11Y_AFFORDANCE_ONLY FN_KNOCK_A11Y_ADMIN_URL FN_KNOCK_A11Y_AUTH_URL
  FN_KNOCK_A11Y_GATEWAY_BIN="$audit_dir/go-reauth-proxy" \
  FN_KNOCK_RUNTIME_SERVER_BIN="$PWD/apps/server-admin-rs/target/runtime-test/server-admin-rs" \
    npm run a11y:audit
)
```

以完整审计退出码为 0 且报告 `0 violations` 为通过标准。v2.6.5 覆盖了 224 组后台路由与主题组合、鉴权页面状态、键盘和焦点流程。扫描数量会随页面变化。尤其注意明暗主题下的事件标题、徽标对比度和键盘焦点。修改代码、依赖或构建配置后，重新构建并复跑完整门禁和 a11y。

### 推送与发布确认

两项本地门禁通过后，先推送网关提交，再提交并推送主仓库。直接在 `main` 开发或本地无法覆盖 CI 环境时，默认先运行 `gh workflow run ci.yml --ref main`，用 `gh run list` 找到运行并以 `gh run watch <运行 ID> --exit-status` 跟进，确认 `headSha` 与待打 Tag 的提交一致，且质量和无障碍检查均通过。**本次 v2.6.5 按明确要求跳过了 main CI。以后如明确跳过 main CI，仍需完成上述两项本地门禁。** 不要将 `release.yml` 的试跑当作普通质量检查。

最后推送与 `version.json` 一致的 Tag。用 `gh run list --commit "$(git rev-parse HEAD)"` 找到该提交的 Release 和 macOS CLI，分别用 `gh run watch <运行 ID> --exit-status` 跟进。macOS 两个架构可能分时排队，先看具体任务状态，避免重复推送。失败时用 `gh run view <运行 ID> --log-failed` 定位原因。仅需重试时用 `gh run rerun <运行 ID> --failed`。修改源码后须重新验证最终提交。

完成后用 `gh release view <Tag> --json isDraft,isPrerelease,publishedAt,assets,url` 核对正式发布状态和附件。草稿即使已有附件也未发布。稳定版还要确认 GitHub Latest、Docker `latest`、COS/CDN 和 `update-moo-index`。已发布的版本不可移动 Tag 或覆盖产物，后续修复应发新版本。

`version.json` 的 `releaseChannel` 控制发布渠道，可取 `stable` 或 `beta`。Beta 仍使用纯数字 `X.Y.Z` 版本号和 `vX.Y.Z` Tag，但 GitHub Release 会标记为 Pre-release；CI 只发布固定版本的安装包与 Docker 镜像，不更新 Docker `latest`、腾讯 COS/CDN、自动更新清单或 GitHub Latest Release。发布说明必须明确提醒用户这是测试版本。

`release status`、`release prepare`、`release gateway-check`、`release check`、发布前置检查以及 Windows/通用 Go 构建都会校验控制 API 契约；如果 Go stub 尚未从当前 proto 生成，流程会在产出安装包或发布资产前失败，并提示运行同步命令。正式发布 CI 还会重新生成全部 Go stub 并要求工作区无差异。

本地 `npm run fn-knock:deploy-fast` 和 Lite 部署需要 fnpack 1.3.4 或支持同一签名格式的版本、Python 3、OpenSSL，以及飞牛开发者证书和私钥。默认读取 `~/Local/fnos-key/developer.crt` 和 `~/Local/fnos-key/developer.key`，其他位置可分别通过 `FN_KNOCK_FPK_CERT` 和 `FN_KNOCK_FPK_KEY` 指定。部署脚本在 Mac 上生成并验证签名 FPK，校验上传后的摘要后再安装。

GitHub 的 `fpk-release-signing` 环境只允许正式发布标签和从 `main` 发起的手动试跑。签名任务校验发布提交后读取环境密钥 `FPK_DEVELOPER_CERT` 与 `FPK_DEVELOPER_KEY`。轮换证书时同步更新这两项和仓库变量 `FPK_SIGNER_SHA256`（证书 DER 的小写 SHA-256）。发布任务会再次核验四个 FPK 的签名，再生成 GitHub Release 的清单、SHA-256 和构建来源证明。

推送与 `version.json` 一致的 `vX.Y.Z` Tag 后，发布工作流会冻结当前源码和 Go 网关提交，完成质量门禁、多平台构建、架构校验、校验清单、SBOM / provenance 及 GitHub Release 发布。

稳定版 Tag 发布流程在 GitHub Release 正式发布成功后，自动执行 `update-moo-index` 任务，按本次 Tag 的两个 FPK 资产摘要和字节大小生成索引，并使用 `GITHUB_TOKEN` 单独提交默认分支的根目录 `moo.json`。Beta、手动试构建和失败的发布不会更新索引。任务使用冻结的发布源码和应用 manifest，合并已有索引并默认保留最近两个稳定版；同一内容重跑不会重复提交，重跑旧版本不会覆盖较新索引，并发写入冲突会重新读取后重试。

若自动更新失败，可在 Actions 中重跑失败的 `update-moo-index` 任务，无需重新构建或发布 Release。该任务需要默认分支允许 `GITHUB_TOKEN` 写入；分支保护拒绝提交时任务会明确失败，不会绕过规则。也可运行 `npm run moo:update` 手动刷新后提交；用 `npm run moo:update -- --tag vX.Y.Z` 指定已发布版本，或用 `npm run moo:update -- /path/to/release.json` 从保存的 GitHub Release API 响应离线生成。生成器拒绝草稿、预发布、缺失安装包或缺失 SHA-256 的数据，校验失败时保留原索引。本地更新与 CI 发布使用同一套合并与校验规则，保留其他应用及生成器未管理的自定义字段（生成器管理的展示字段仍从 manifest 同步）。

同版本、同架构的 SHA-256 发生变化时，默认报错并保留原索引。正常修复应递增版本号，不能覆盖已发布安装包；只有确认需要替换时才显式传入 `--allow-republish`，此参数仅允许更新索引，不能消除客户端或镜像旧缓存造成的校验失败。CI 不启用此覆盖选项。使用 `--keep N` 调整保留数量（默认 `2`，`0` 表示保留全部已有版本）；该选项不会自动补回已删除的历史节点。保留历史版本用于查验与排障，不保证应用数据支持降级。

## 支持项目

如果 fn-knock 对你有帮助，可以请作者喝杯咖啡，支持项目继续维护。

<p align="center">
  <img src="./assets/QR_PAY.JPG" alt="赞助二维码" width="260">
</p>

## License

[MIT](./LICENSE)
