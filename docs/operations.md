# 验证与运维

## 本地检查和接口回归

普通检查不需要数据库：

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

完整验证需要独立 MySQL 8.0+ 测试实例，数据库名称必须以 `_test` 结尾。测试账号需要创建和删除测试数据库、创建表和触发器的权限。测试自行创建唯一名称的子数据库，正常结束和断言失败都会清理；不会读取应用的 `config.yaml`。

```sh
docker run -d --name south-admin-test-mysql -p 127.0.0.1:13316:3306 \
  -e MYSQL_ROOT_PASSWORD=local-test-password -e MYSQL_DATABASE=south_admin_test mysql:8.4
# 等待 MySQL 完成初始化后执行。
export TEST_DATABASE_URL='mysql://root:local-test-password@127.0.0.1:13316/south_admin_test'
export AUDIT_TEST_DATABASE_URL="$TEST_DATABASE_URL"
cargo build --locked
cargo test --locked -- --include-ignored
docker rm -f south-admin-test-mysql
```

PowerShell 使用 `$env:TEST_DATABASE_URL = '连接串'` 和 `$env:AUDIT_TEST_DATABASE_URL = $env:TEST_DATABASE_URL` 设置变量。CI 自动运行完整验证，包括启动编译后的服务并发送真实 HTTP 请求。短信身份验证未接入，不测试短信发送。

## 日志性能

`migrations/202612220001_add_log_page_indexes.sql` 为日志排序和类型筛选添加缺失的复合索引。已有可用的同前导列索引会复用，不额外创建同用途索引。SQL 可单独重复执行，SQLx 启动迁移会记录版本，不要修改已执行的迁移文件。

升级前备份数据库，并在独立数据库验证迁移。大表建索引会占用 I/O 和存储，在线 DDL 仍可能等待元数据锁，应安排维护时间并监测影响。若先手工执行 SQL，之后启动服务会识别已有索引并记录迁移版本。

响应新增 `Server-Timing` 头：`app` 为审计写入前的处理耗时，`audit` 为审计落库等待耗时，`total` 为两者及中间处理的总耗时，单位毫秒。它不包含客户端网络传输；`sys_log.latency` 保持原有业务耗时语义。审计仍同步写入，避免改变日志可靠性和响应前可查询到日志的行为。

使用真实筛选条件执行 `EXPLAIN ANALYZE`，分别观察计数、排序和数据读取。精确总数、用户名包含匹配、页码及空页响应保持原有语义；不能把包含匹配改为前缀匹配来获得索引收益。

## 日志保留

不默认自动删除已有日志。按业务审计要求确定保留日期、备份或归档后，在 MySQL 客户端同一会话中执行：

```sql
SET @log_retention_before = '2026-01-01 00:00:00'; -- 替换为已确定的保留起点
SELECT COUNT(*) FROM sys_log WHERE create_at < @log_retention_before;
SOURCE scripts/prune-logs.sql;
```

脚本每次最多删除 1000 条。确认影响后分批重复执行，直到 `deleted_rows` 为 0；未设置截止日期时不会删除数据。先在测试库验证，勿将示例日期直接用于业务库。

## 构建与发布

在 macOS/Linux 或 Windows 的 WSL/Git Bash 执行：

```sh
sh scripts/build-image.sh linux/amd64
```

脚本按时间、Git 短版本和架构生成镜像标签及 `dist/` 下的归档，只在构建成功、镜像架构匹配后导出，归档和 SHA-256 校验文件应一起上传。也可传入唯一发布版本：`sh scripts/build-image.sh linux/amd64 20261222.1`。有未提交代码时，Git 短版本仅表示基线提交，应在正式提交后构建发布产物。

服务器先执行 `sha256sum -c <归档名>.sha256`，通过后 `docker load -i <归档名>.tar`，再指定输出的完整镜像标签：

```sh
export SOUTH_ADMIN_IMAGE='south-admin-rust:<脚本输出的版本>-amd64'
export SOUTH_ADMIN_PLATFORM='linux/amd64'
docker compose config --quiet
docker compose up -d --force-recreate
docker compose logs --tail=100 south-admin-rust
```

Compose 仍兼容已有的 `south-admin-rust:v1` 标签；默认平台为 x86_64 服务器对应的 `linux/amd64`。ARM 服务器需构建 `linux/arm64` 并相应设置 `SOUTH_ADMIN_PLATFORM`。若需要回滚，将 `SOUTH_ADMIN_IMAGE` 改为上一个已验证的版本再重建容器。
