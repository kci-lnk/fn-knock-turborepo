# OpenWrt 安装与维护

## LuCI 恢复助手

**先备份，再刷机。** 在原机升级到支持 FRP 完整备份的版本，确认每个实例的地址、代理和启用状态都正确，再从敲门管理面板重新导出 `.knock`，保存到电脑。备份包含 Token 等敏感内容，保护口令内置于程序中。请限制访问，只导入可信来源的备份。

旧版备份可能仅有 FRP 实例索引。导入这类备份会保留目标机现有的 FRP 配置和启用状态。旧包中没有保存的 Token 无法从包中找回。若原机仍在，请另存数据目录下的 `frp/frpc.toml` 和 `frp/instances/<id>/frpc.toml`。默认数据目录为 `/etc/fn-knock/data`。配置中引用的外部证书、密钥和附加文件需另行迁移到对应路径。

### 选择恢复入口

从[官方发布页](https://github.com/kci-lnk/fn-knock-turborepo/releases)获取与目标版本配套的独立助手，核对来源和校验和后在 LuCI 软件包管理中安装。OpenWrt 24.10 使用 `luci-app-fn-knock-restore_<版本>-1_all.ipk`，25.12 使用 `luci-app-fn-knock-restore-<版本>-r1.apk`。助手是本地安装的信任起点，首次安装需遵循固件对第三方包的信任要求。请勿全局关闭签名校验。

- **保留配置升级**。刷机前安装助手，运行 `sysupgrade -l | grep fn-knock-restore`，核对菜单、视图、权限、服务脚本、清单、公钥和保留规则。选择保留配置升级。助手自身的保留清单不包含用户备份和运行数据。若新固件不带 LuCI、缺少依赖或未保留入口，请先补装。
- **全新刷机**。连接网络并校准时间，在带 LuCI 的系统安装助手。预装了助手的固件可直接使用。

### 安装并恢复

1. 进入 LuCI 的「服务 → 敲门恢复助手」，上传不超过 128 MiB 的 `.knock`。确保临时空间、闪存和内存充足。恢复会覆盖现有配置，并自动启动备份中已启用的 FRP 实例。
2. 点击「安装并恢复」。助手会核对上传回执与实际备份的 SHA-256。若文件被其他页面替换，需重新上传。已有兼容主包时会重启服务并导入。如需安装，助手按当前架构和包管理器选择与助手**同一发行版本**的主包，校验内置清单的 usign 签名、文件大小和 SHA-256。APK 安装使用临时公钥目录。路由器需要能访问 GitHub Releases 和固件软件源。助手不会把备份上传到发布服务器。
3. LuCI 断开后重新登录查看原任务，不用重复提交。后端就绪后，助手记录约 3 分钟的实例状态。进程启动、连接 FRP 服务端、代理能从外网访问需要分别确认。缺少 frpc 时会尝试自动安装，失败后可在敲门面板单独重试组件下载。请迁移外部文件并检查代理端口及防火墙。
4. 安装或导入失败时，根据提示检查网络、版本、架构、存储、备份和服务启用状态，再上传重试。新装导入失败会暂停开放管理入口。放弃本次上传不会解除该限制。若确认要放弃恢复，请清除待处理任务并重启敲门服务。已提交的导入不会因服务重启重复执行。

助手包不区分 CPU。主包支持 `x86_64`、`aarch64_cortex-a53`、`aarch64_generic`、`arm_cortex-a7_neon-vfpv4` 和 `arm_cortex-a5_vfpv4`。构建时将主包摘要和签名随助手一起发布，故同一版本的助手和主包应来自同一次构建。构建机需要 OpenSSL、Docker 和 usign。缺少 usign 时使用 curl 和 C 编译器构建经摘要校验的固定版本。

开发验证可运行 `npm run fn-knock:openwrt:test` 和 `npm run fn-knock:openwrt:test-restore`。后者在两个 OpenWrt 容器中使用测试主包和本地下载替身，验证安装、保留清单、错误处理和后端交接。正式发布前仍需用真实主包在目标固件上验证刷机、LuCI 登录、低内存恢复及 FRP 连通性。

## 手动网关放行

LuCI 的敲门 Knock 页面提供“防火墙来源区域”和“放行防火墙”按钮。
先保存并应用网关端口，再选择来源区域并点击按钮。默认使用已有规则的区域，
否则选择 `wan`；没有 `wan` 时必须手动选择。仅放行网关 TCP 端口（默认 7999），
覆盖 IPv4/IPv6 到路由器自身的入站流量，不开放管理后台或内部 API 端口。

规则保存到 `firewall.fn_knock_gateway_ingress`，由 OpenWrt 在重启时正常加载。
更改网关端口或来源区域后，需要再次点击；重复点击更新同一规则并重新尝试重载。
页面状态说明的是已保存配置，不能证明外网连通性。
撤销放行请在 LuCI 原生防火墙页面删除 `Allow-FnKnock-Gateway` 规则。
服务安装、升级、启动、停止、重启、配置保存和卸载均不会自动增删该规则。

## SSL 运行依赖

证书上传校验和本地 CA 初始化、签发需要 `openssl` 命令，由 OpenWrt 的
`openssl-util` 软件包提供。IPK/APK 安装包会声明此依赖；自定义
`FN_KNOCK_OPENWRT_DEPENDS` 时也需要保留它。

旧版本若在上传证书时提示 `证书格式无效: No such file or directory (os error 2)`，
或初始化本地 CA 失败，可通过 SSH 以 root 安装缺失依赖：

```sh
# 使用 opkg 的系统
opkg update && opkg install openssl-util
# 使用 apk 的系统（与上面二选一）
apk update && apk add openssl-util

PATH=/usr/sbin:/usr/bin:/sbin:/bin openssl version
```

确认输出版本号后，在面板重试原操作，通常无需重启服务。

## 实现约定

- `/usr/libexec/fn-knock-firewall status` 只读取已提交配置，返回 JSON，包括
  `state`（`absent`、`configured`、`conflict`）、`port`、`source_zone`、
  `configured_port` 和 `zones`。
- `allow <zone> <expected-port>` 是唯一写入入口。端口从已提交的 `fn-knock`
  配置读取，并与页面传入端口核对，防止使用过期页面放行错误端口。
- 使用 BusyBox ash、ubus/rpcd、jshn 和系统防火墙 init 脚本；不增加 fw3/fw4、
  iptables 或 nftables 软件包依赖，不直接运行包过滤命令。
- helper 的工具和库路径固定，不接受环境变量替换执行路径；故障注入仅在临时测试副本中进行。
- 每次操作使用独立 rpcd UCI 会话，不提交或丢弃其他 CLI/LuCI 会话的暂存修改。
  发现默认 CLI 暂存的防火墙修改时拒绝执行，防止系统重载顺带激活这些修改。
  LuCI ACL 只开放状态查询和指定 helper 的 `allow` 命令，没有通用 firewall 写权限。
- 不覆盖同名非本应用规则，也不覆盖包含额外字段、列表或限制的已有规则。
- 写入或提交失败时不重载；`reload_failed` 表示规则已保存，但重载失败，可以重试。
- 使用原子目录锁，最多等待约 4 秒。进程正常退出会释放锁。若被 SIGKILL 后持续报告
  `busy`，管理员确认没有正在执行的 helper 后，可删除空目录
  `/var/run/fn-knock-firewall.lock.d`；不要删除正在使用的锁。

## 验证

```sh
bash scripts/tests/test-openwrt-firewall.sh
FN_KNOCK_TEST_OPENWRT_IMAGE=openwrt/rootfs:x86-64-21.02.7 bash scripts/tests/test-openwrt-firewall.sh
bash scripts/tests/test-openwrt-runtime-contract.sh
bash scripts/tests/test-openwrt-tar-compat.sh
```

防火墙测试需要 Node.js 和 Docker，默认使用 OpenWrt 23.05.5 x86-64 容器，
仅挂载只读源码，不操作宿主机防火墙。测试使用真实 BusyBox、jshn、UCI、ubus、rpcd，
覆盖 ACL、隔离事务、重复和并发点击、区域切换、规则冲突、非法输入与失败重试。
重载通过测试替身检查调用与故障处理，fw4 另执行规则生成验证。

OpenWrt 21.02.7 的同一套 helper 测试可验证 fw3 年代的运行环境。
容器没有内核 iptables filter 表时，明确跳过 fw3 规则生成。
实际 fw3/fw4 防火墙重载、IPv4/IPv6 外部连通性和整机重启后的持久性仍需在路由器上验收。

### HTTP/3

HTTP/3 默认关闭。启用前需要 TLS 证书，并额外放行网关的 UDP 端口（默认 `7999/udp`），保留 TCP 入口。公网端口映射与验证方式见 [HTTP/3 部署说明](../../docs/http3.md)。
