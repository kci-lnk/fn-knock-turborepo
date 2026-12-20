# 鉴权服务升级和故障验证

## 适用范围

新版管理端依赖控制协议 29。构建网关时使用 `version.json` 的 `gatewayCommit`。若网关版本不匹配，先修复配套版本，再恢复对外流量。一次仅运行一个管理端实例。服务会对数据库旁的 `.publisher.lock` 文件持有进程锁。

## 升级

1. 先排空请求，停止旧管理端和网关，暂停会写库的维护任务。保留配置、数据库及 WAL，确认磁盘空间足够容纳一致性备份和迁移事务。普通配置备份不包含登录状态。
2. 同时替换管理端和网关。管理端第一次打开 v2 库时验证完整性，健康库用 SQLite 生成 `.migration-v3.*.bak` 后再迁移。遇到可修复的索引异常时改为保存修复前快照，见下文。备份包含认证材料，需按数据库本身的敏感等级保护。
3. v3 保留原会话键、绑定摘要和 TTL。会话、绑定、活跃地址详情、授权归属、事件分别存储。过期由原始 TTL、会话期限和当前策略共同判断。旧聚合记录不参与恢复。迁移失败会回滚，排查空间、完整性或校验和错误后重试。
4. 确认原浏览器可访问先前允许的域名，已撤销和过期的 Cookie 无效。验证管理员注销、不同凭据共用 IP、跨 IP 切换及手工白名单。检查托管防火墙、网关信任 IP 和限流豁免均已更新，再恢复流量。

可用只读 SQL 检查发布进度。持续出现 `desired > applied` 表示仍有待确认的更改。缓存只在撤权或权限变化时递增，`cache_ack` 与 `cache_revision` 比较。其余三项与 `desired` 比较。失败后服务会重建当前快照并重试。

```sql
SELECT desired, applied, cache_revision, cache_ack,
       throttle_ack, firewall_ack, trusted_ack FROM auth_publish_state;
PRAGMA foreign_key_check;
```

## 升级时的 SQLite 检查与修复

迁移到 v3 前以及旧版 v3 库第一次启动时，管理端执行完整的 `integrity_check` 和 `foreign_key_check`。成功后在 `storage_meta` 写入 `sqlite.kv_integrity.v1` 标记，后续普通启动跳过本轮扫描。原有迁移版本及校验和保持不变。

### 自动修复的范围

- 修复范围限于 `kv_keys` 和 `kv_zset`。只有索引损坏时，使用 `REINDEX` 重建索引，保留原表和外键约束。
- 父记录重复时，只合并键、类型及过期时间都相同的记录，保留其中最小的 rowid。其他记录保留原 rowid。程序会逐行核对保留的数据。
- 隔离一条有序集合记录需要同时满足以下条件。父表恰好多出一条完全重复的记录，所有父键都以 `fn_knock:` 开头，有序集合恰好只有一条缺少父键的记录，且该记录的键是缺少此前缀的非空文本、不含空字符，成员和分数类型均符合表定义。原始行保存在修复前快照中。仅有一条陌生孤立记录时，程序不会自行删除它。
- 发现空主键、键类型或过期时间冲突、同一有序集合成员重复、业务键缺少父记录、表定义与预期不符或结构损坏时，停止自动修复。程序不会补造父键或重置数据库。

### 快照与失败处理

管理端在启动读服务前锁定写入，确认检查期间没有其他连接提交变更，再用 SQLite 备份接口读取包含已提交 WAL 数据的快照，在临时副本上演练。请为原库、快照、演练副本、临时排序文件及 WAL 预留磁盘空间。

演练通过后，管理端将原始快照保存到数据库旁的 `<库名>.pre-repair.<SHA256>.bak`。重复启动时，只有内容校验相同且没有关联的 WAL、SHM 或回滚日志才能复用同名快照。快照包含敏感信息和原有损坏数据，应限制访问，不能直接当作健康库恢复。

正式修复、待执行的 v3 迁移和检查标记在同一事务提交。启动迁移阶段使用 `synchronous=FULL`，成功后恢复运行时的 `NORMAL`。提交前再次检查完整性和外键，失败会回滚。日志中的 `SQLite KV repair committed` 会记录合并和隔离的行数。升级后仍应核对访问策略和登录行为，检查设备存储健康状况。

| 失败阶段 | 排查方向 |
| --- | --- |
| `kv.inspect`、`kv.structure` | 检查数据库能否读取、表结构或索引定义是否改变 |
| `kv.rehearsal` | 检查临时空间、冲突记录、孤立记录及修复范围外的异常 |
| `kv.snapshot` | 检查快照写入权限、磁盘空间、同名快照及其关联文件 |
| `kv.rebuild` | 检查原库写入错误、逐行比对结果和剩余完整性错误 |

失败后保留原库、WAL、快照和诊断包。不要删除数据库、降低迁移标记或强行跳过外键检查。

## 降级到 v2.6.1

停止流量和新版服务，确认外部托管防火墙与网关的临时授权已撤回。使用新版程序离线生成新文件，不能覆盖现有路径。转换器不会连接设备防火墙或自动切换正在使用的数据库。

```sh
server-admin-rs export-v2-database /data/state.sqlite3 /data/legacy.sqlite3
```

核对新文件的配置及手工白名单，保留原库，再让配套旧版服务使用独立的 `legacy.sqlite3` 路径。不要混用不同数据库的 WAL 和 SHM 文件。旧会话、临时绑定、自动白名单和规则授权会被清除，用户需要重新登录。切勿直接降低版本标记，也不要用升级前快照覆盖后来发生的撤权。

## 回归验证

运行 `cargo test --manifest-path apps/server-admin-rs/Cargo.toml --lib storage::redis_compat::tests::recovery` 验证损坏索引、重复键、孤立记录、快照保护和事务回滚。

在临时目录使用两个版本的命令行程序执行往返测试。脚本只对自己创建的合成库调用初始化命令。

```sh
python3 scripts/verify-auth-storage-upgrade.py /path/to/previous /path/to/candidate --sessions 1024 --noise-keys 100000
cargo test --manifest-path apps/server-admin-rs/Cargo.toml --lib authorization_bursts_share -- --nocapture
node --test scripts/tests/auth-performance.test.mjs
bash scripts/verify-go-control-api-contract.sh
```

Linux 隔离压测支持用 `--noise-keys 100000` 加入十万条无关 KV。新增场景包括 `session_touch` 和 `session_roam`。前者预置到期的活跃时间，后者预置另一地址。首个请求可能在预热期完成变更，需结合刷新计数和突发测试解读。正式验收分别覆盖 64 和 1024 个会话、32 并发持续 10 分钟、128 并发突发及恢复，冷缓存与热缓存分开记录。在真实 NAS 上复核单独预检、单独验证与合并鉴权的 P99、超时率、错误放行数、内存和 SQLite 等待时间。

若再次出现 503，检查管理端运行诊断的 `request_timeout` 事件。查看 `auth_mode`、`capacity_wait_ms`、`phase` 和 `phase_elapsed_ms`。首次处理超时自动开始 60 秒采集，15 分钟内不重复自动启动。用户取消刷新、主连接等待和主连接执行需要分别排查。无法确认授权时仍会拒绝访问。
