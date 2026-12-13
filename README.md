# South Admin Rust

South Admin 后端使用 Actix Web、SQLx 和 MySQL。服务沿用 FastAPI 项目的数据库结构和账号密码哈希。

## 安装 Rust 工具链

按 [Rust 官方安装指南](https://rust-lang.org/tools/install/) 安装 rustup。Windows 使用 MSVC 工具链时，如安装程序提示缺少 Visual Studio C++ 生成工具，按提示安装后重新打开 PowerShell。

在项目根目录执行以下命令，安装并确认项目指定的 Rust 版本和组件。

```powershell
rustup toolchain install 1.99.1 --profile minimal --component rustfmt --component clippy
rustup show active-toolchain
rustc --version
cargo build --locked
```

`rust-toolchain.toml` 固定 Rust `1.99.1`，并声明 `rustfmt` 和 `clippy`。在项目目录运行 `cargo` 时，rustup 会自动选用该版本。`--locked` 让 Cargo 按 `Cargo.lock` 中的依赖版本构建。

## 启动

准备一个已有 South Admin 表和可用账号的 MySQL 数据库。本地空库可以先按 FastAPI 项目的文档创建表和初始化测试数据。Rust 启动时仅连接数据库。

在 PowerShell 中配置数据库连接和 JWT 密钥后启动。

```powershell
$env:DATABASE_URL = 'mysql://username:password@127.0.0.1:3306/south_admin'
$env:JWT_SECRET = '<替换为本次部署的 JWT 密钥>'
cargo run --locked
```

连接串使用 `mysql://`。用户名或密码中的 URL 保留字符需要进行百分号编码。默认监听 `127.0.0.1:8000`，可通过 `BIND_ADDR` 调整。`JWT_ALGORITHM` 默认 `HS256`，也支持 `HS384` 和 `HS512`。`JWT_EXPIRE_MINUTES` 默认 `1440`。需要沿用 Python 签发的会话时，设置相同的签名算法和密钥。

React 开发环境的 Vite 代理默认把 `/api` 转发至 `127.0.0.1:8000`，并移除 `/api` 前缀。部署时按同样的路径规则配置反向代理。

## 已迁移的接口

| 方法 | 路径 | 用途 |
| --- | --- | --- |
| POST | `/system/user/login` | 使用现有账号登录并取得 Bearer Token |
| POST | `/system/user/logout` | 返回退出登录结果 |
| GET | `/system/user/refreshPermissions` | 读取当前用户、角色和权限 |
| GET | `/system/user/list` | 获取启用且未删除的用户 |
| GET | `/system/menu/list` | 获取当前用户的侧栏菜单树 |
| GET | `/system/menu/page`、`/system/menu/detail` | 查询管理用菜单树与菜单详情 |
| POST、PUT、DELETE | `/system/menu/create`、`/system/menu/update/{id}`、`/system/menu/{id}` | 新增、编辑和删除菜单 |
| POST、PUT | `/system/menu/batchDelete`、`/system/menu/changeState` | 批量删除菜单和切换状态 |
| GET | `/system/user/page` | 用户分页，支持 `page`、`pageSize`、`username`、`email`、`phone` |
| GET | `/system/user/detail?id={id}` | 读取用户详情与 `roleIds` |
| POST | `/system/user/create` | 新增用户并分配角色 |
| PUT | `/system/user/update/{id}` | 更新用户资料和角色 |
| DELETE | `/system/user/{id}` | 软删除用户 |
| POST | `/system/user/batchDelete` | 接收 `ids` 并批量软删除 |
| POST | `/system/user/updatePassword` | 校验旧密码并修改当前登录用户的密码 |
| GET | `/system/role/list` | 为用户表单提供角色选项 |
| GET | `/system/role/page` | 角色分页，支持 `page`、`pageSize`、`name` |
| GET | `/system/role/detail?id={id}` | 读取角色详情与已授权菜单 ID |
| POST | `/system/role/create` | 新增角色及其菜单权限 |
| PUT | `/system/role/update/{id}` | 编辑角色资料和菜单权限 |
| DELETE | `/system/role/{id}` | 软删除角色 |
| GET | `/system/role/authorize?roleId={ids}` | 查询授权树，支持用逗号分隔角色 ID |
| POST | `/system/role/authorize` | 按 `roleId` 和 `menuIds` 替换角色授权 |
| GET | `/system/log/page` | 操作日志分页，支持 `page`、`pageSize`、`username`、`type` |
| POST、DELETE | `/system/log/create`、`/system/log/batchDelete`、`/system/log/{id}` | 前端异常上报、批量删除和单条删除 |
| GET | `/system/permission/page`、`/system/permission/detail`、`/system/permission/list` | 权限分页、详情和列表 |
| POST、PUT、DELETE | `/system/permission/create`、`/system/permission/update/{id}`、`/system/permission/{id}` | 管理员维护权限 |
| GET | `/content/article/page`、`/content/article/detail` | 文章分页和详情 |
| POST、PUT、DELETE | `/content/article/create`、`/content/article/update/{id}`、`/content/article/{id}`、`/content/article/batchDelete` | 文章新增、更新、删除和批量删除 |
| GET | `/dashboard` | 返回与 FastAPI 一致的数据总览响应 |
| GET | `/` | 返回服务根路径响应 |

菜单管理查询会保留筛选命中的菜单及其祖先，侧栏继续按当前账号的菜单权限返回。菜单写入与按钮权限、角色关联一起提交。清空菜单规则时解除权限关联，权限记录由权限接口独立维护。

用户资料编辑会清空省略或传空的姓名、邮箱和手机号。省略 `roleIds` 或传 `null` 时保留角色，传空数组时清空角色。删除保留账号记录，已使用的用户名仍由数据库唯一约束保留。用户与角色关联在同一个事务中更新。

角色编辑省略 `authorize` 或传 `null` 时保留授权，传空数组时清空授权。非管理员查询授权树时只能使用自己持有的角色 ID，授予菜单时也限于自己已持有的菜单。角色资料和菜单关联在同一个事务中更新。

## 只读模式与操作审计

启动前设置 `$env:READONLY_ENABLED = '1'` 可开启只读模式。允许 `GET`、`HEAD`、`OPTIONS` 和登录路径。被拦截的请求返回 HTTP `200`，响应体包含业务码 `500`、只读提示和空字符串 `data`。

服务使用现有的 `sys_log` 表记录操作，数据库账号需要该表的 `INSERT`、`SELECT` 和 `DELETE` 权限。审计按业务码记录成功或失败，保存脱敏后的参数，移除地址中的查询串。客户端异常上报使用登录账号，异常详情以通用提示入库。拒绝写入时仍会记录失败操作，请求体保持未读取。审计写入失败会记录服务端警告，原请求响应照常返回。

## 检查

```powershell
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

只读与审计的 MySQL 集成测试使用独立测试库，在单独的连接上创建临时表。

```powershell
$env:AUDIT_TEST_DATABASE_URL = 'mysql://username:password@127.0.0.1:3306/south_admin_audit_test'
cargo test --locked rejected_writes_are_audited_without_running_the_handler -- --ignored
```
