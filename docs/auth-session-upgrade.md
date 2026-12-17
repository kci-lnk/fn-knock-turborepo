# 鉴权服务升级和故障验证

## 适用范围

新版管理端依赖控制协议 29。构建网关时使用 `version.json` 的 `gatewayCommit`。若网关版本不匹配，先修复配套版本，再恢复对外流量。一次仅运行一个管理端实例。服务会对数据库旁的 `.publisher.lock` 文件持有进程锁。

## 升级

1. 先排空请求，停止旧管理端和网关，暂停会写库的维护任务。保留配置、数据库及 WAL，确认磁盘空间足够容纳一致性备份和迁移事务。普通配置备份不包含登录状态。
2. 同时替换管理端和网关。管理端第一次打开 v2 库时验证完整性，用 SQLite 生成 `.migration-v3.*.bak` 后再迁移。备份包含认证材料，需按数据库本身的敏感等级保护。
3. v3 保留原会话键、绑定摘要和 TTL。会话、绑定、活跃地址详情、授权归属、事件分别存储。过期由原始 TTL、会话期限和当前策略共同判断。旧聚合记录不参与恢复。迁移失败会回滚，排查空间、完整性或校验和错误后重试。
4. 确认原浏览器可访问先前允许的域名，已撤销和过期的 Cookie 无效。验证管理员注销、不同凭据共用 IP、跨 IP 切换及手工白名单。检查托管防火墙、网关信任 IP 和限流豁免均已更新，再恢复流量。

可用只读 SQL 检查发布进度。持续出现 `desired > applied` 表示仍有待确认的更改。缓存只在撤权或权限变化时递增，`cache_ack` 与 `cache_revision` 比较。其余三项与 `desired` 比较。失败后服务会重建当前快照并重试。

```sql
SELECT desired, applied, cache_revision, cache_ack,
       throttle_ack, firewall_ack, trusted_ack FROM auth_publish_state;
PRAGMA foreign_key_check;
```

## 降级到 v2.6.1

停止流量和新版服务，确认外部托管防火墙与网关的临时授权已撤回。使用新版程序离线生成新文件，不能覆盖现有路径。转换器不会连接设备防火墙或自动切换正在使用的数据库。

```sh
server-admin-rs export-v2-database /data/state.sqlite3 /data/legacy.sqlite3
```

核对新文件的配置及手工白名单，保留原库，再让配套旧版服务使用独立的 `legacy.sqlite3` 路径。不要混用不同数据库的 WAL 和 SHM 文件。旧会话、临时绑定、自动白名单和规则授权会被清除，用户需要重新登录。切勿直接降低版本标记，也不要用升级前快照覆盖后来发生的撤权。

## 回归验证

在临时目录使用两个版本的命令行程序执行往返测试。脚本只对自己创建的合成库调用初始化命令。

```sh
python3 scripts/verify-auth-storage-upgrade.py /path/to/previous /path/to/candidate --sessions 1024 --noise-keys 100000
cargo test --manifest-path apps/server-admin-rs/Cargo.toml --lib authorization_bursts_share -- --nocapture
node --test scripts/tests/auth-performance.test.mjs
bash scripts/verify-go-control-api-contract.sh
```

Linux 隔离压测支持用 `--noise-keys 100000` 加入十万条无关 KV。新增场景包括 `session_touch` 和 `session_roam`。前者预置到期的活跃时间，后者预置另一地址。首个请求可能在预热期完成变更，需结合刷新计数和突发测试解读。正式验收分别覆盖 64 和 1024 个会话、32 并发持续 10 分钟、128 并发突发及恢复，冷缓存与热缓存分开记录。在真实 NAS 上复核单独预检、单独验证与合并鉴权的 P99、超时率、错误放行数、内存和 SQLite 等待时间。

若再次出现 503，检查管理端运行诊断的 `request_timeout` 事件。查看 `auth_mode`、`capacity_wait_ms`、`phase` 和 `phase_elapsed_ms`。首次处理超时自动开始 60 秒采集，15 分钟内不重复自动启动。用户取消刷新、主连接等待和主连接执行需要分别排查。无法确认授权时仍会拒绝访问。
