# South Admin Rust

South Admin 后台管理系统的后端服务，使用 Rust、Actix Web、SQLx 和 MySQL，提供登录、用户、角色、菜单、权限、文章和操作日志等功能。

下面以 **Windows + PowerShell** 为例，从安装环境到启动服务逐步说明。项目路径按本机的 `D:\case\south-admin-rust` 编写；如果代码在其他位置，请替换命令中的路径。

## 快速开始

### 1. 安装 Rust 和编译工具

首次运行需要安装以下工具，已经安装的可以跳过：

1. 打开 [Rust 官方安装页面](https://rust-lang.org/tools/install/)，下载适合电脑的 Windows 安装程序，按提示安装 rustup。
2. 按照 [Rust 官方 Windows 编译环境说明](https://rust-lang.github.io/rustup/installation/windows-msvc.html) 安装 Visual Studio C++ 生成工具。在安装器中勾选“使用 C++ 的桌面开发”，保留 MSVC 编译工具和 Windows SDK。只安装 VS Code 无法提供这些编译工具。
3. 安装完成后，关闭原来的 PowerShell，再打开一个新窗口。

进入项目目录，安装项目指定的 Rust 版本：

```powershell
cd D:\case\south-admin-rust
rustup toolchain install 1.99.1 --profile minimal --component rustfmt --component clippy
rustc --version
cargo --version
```

`rustc --version` 应显示 `1.99.1`。项目通过 `rust-toolchain.toml` 固定版本，在项目目录执行 Cargo 命令时会自动使用它。

### 2. 准备 MySQL 数据库

先确认 MySQL 已启动，并准备好连接地址、端口、用户名、密码和数据库名。没有安装 MySQL 时，按 [MySQL 官方 Windows 安装说明](https://dev.mysql.com/doc/refman/8.4/en/windows-installation.html) 完成安装。

数据库中需要已有 South Admin 的表和登录账号，例如 `sys_user`、`sys_role`、`sys_menu` 和 `sys_log`。服务启动时会自动执行 `migrations/` 中尚未应用的 SQL 文件；当前尚未提供业务表初始化迁移，因此首次使用仍需准备表和账号。服务不会自动创建数据库或添加默认账号。

- 已有可用的 South Admin 数据库：直接进入第 3 步，填写它的连接信息。
- 第一次使用、只有空库：先完成文末的[首次初始化数据库](#首次初始化数据库)，再回到第 3 步。

### 3. 配置数据库连接

在 PowerShell 中执行以下命令。已有 `config.yaml` 时保留原文件：

```powershell
cd D:\case\south-admin-rust
if (-not (Test-Path config.yaml)) {
    Copy-Item config.example.yaml config.yaml
}
notepad config.yaml
```

在记事本中填写实际的数据库连接信息，保存后关闭：

```yaml
database:
  host: '127.0.0.1'
  port: 3306
  username: 'root'
  password: 'your_password'
  database: 'south_admin'
```

| 字段 | 如何填写 |
| --- | --- |
| `host` | MySQL 所在电脑的地址，本机通常为 `127.0.0.1` |
| `port` | MySQL 端口，通常为 `3306` |
| `username` | MySQL 登录用户名，例如 `root`，与后台页面的登录账号不同 |
| `password` | 上面这个 MySQL 用户的实际密码 |
| `database` | 已准备好表和账号的数据库名称，例如 `south_admin` |

保留 YAML 缩进，使用空格，不要使用 Tab。密码按原值填写，不需要 URL 编码；如果含单引号，用两个连续单引号表示，例如 `password: 'it''s-a-password'`。空密码写成 `password: ''`。

数据库连接只从当前运行目录的 `config.yaml` 读取。该文件已加入 Git 忽略规则，供本机使用；配置模板是 `config.example.yaml`。

### 4. 设置登录密钥并启动

JWT 密钥用于签发和校验登录凭证。数据库账号密码在 `config.yaml` 中配置，JWT 密钥单独在 PowerShell 中设置。

先准备一段至少 32 个字符的随机字符串并妥善保存，替换下面的示例密钥，然后在**同一个 PowerShell 窗口**执行：

```powershell
cd D:\case\south-admin-rust
$env:JWT_SECRET = 'replace-this-with-your-own-random-secret-at-least-32-characters'
cargo run --locked
```

第一次启动会下载依赖并编译，耗时可能较长。`--locked` 表示使用项目锁定的依赖版本。

连接数据库后，程序先执行待应用的数据库迁移，成功后才启动 HTTP 服务。迁移执行记录保存在 `_sqlx_migrations` 表中，重复启动不会重复执行已成功应用的版本。数据库账号需要创建和读写该记录表的权限，以及各迁移 SQL 所需的权限。

看到下面这行输出，说明服务已经开始监听：

```text
South Admin API listening on http://127.0.0.1:8000
```

保持该窗口打开。需要停止服务时，在窗口中按 `Ctrl+C`。修改 `config.yaml` 后也需要停止并重新启动服务。

### 5. 检查服务是否可用

在浏览器中打开 [http://127.0.0.1:8000/](http://127.0.0.1:8000/)，应看到：

```json
{"message":"Hello World"}
```

这是后端接口响应。后台管理页面需要另外启动前端项目，见下方说明。当前服务未提供 `/docs` 或 `/redoc` 文档页面。

要检查账号能否登录，另开一个 PowerShell 窗口，填写数据库中已有的后台账号和密码：

```powershell
$body = @{
    username = 'admin'
    password = 'admin123'
} | ConvertTo-Json

$result = Invoke-RestMethod -Method Post `
    -Uri 'http://127.0.0.1:8000/system/user/login' `
    -ContentType 'application/json; charset=utf-8' `
    -Body $body

$result.code
$result.message
```

登录成功时，业务码为 `200`，消息为“登录成功”。`admin` / `admin123` 仅适用于完成下方初始化和密码设置的示例账号；已有数据库请使用实际账号。根路径访问成功只表示服务在运行，登录检查还会验证账号及相关表是否可用。

`POST /system/user/forgetPassword` 接收前端密码找回请求。当前尚未开通短信身份验证，接口返回 HTTP 200、业务码 `500` 和“暂未开通密码找回，请联系管理员”，不会修改密码。已登录用户可通过修改密码功能更新自己的密码。

### 6. 下次如何启动

环境和数据库只需准备一次。下次打开 PowerShell，进入项目目录，设置**之前保存的同一个 JWT 密钥**并启动即可：

```powershell
cd D:\case\south-admin-rust
$env:JWT_SECRET = '填写之前保存的 JWT 密钥'
cargo run --locked
```

环境变量只对当前 PowerShell 窗口及其启动的进程生效，新窗口需要重新设置。更换 JWT 密钥后，旧密钥签发的登录凭证会失效，需要重新登录。

## 启动前端页面（可选）

配套前端位于 `D:\case\south-admin-react`。先按[前端项目说明](../south-admin-react/README.md)准备 Node.js 和 pnpm，再另开一个 PowerShell 窗口执行：

```powershell
cd D:\case\south-admin-react
pnpm install
pnpm dev
```

浏览器打开前端终端显示的地址，当前默认端口为 `7000`。前端开发配置通过 `/api` 将请求转发到 `http://127.0.0.1:8000`，转发时去掉 `/api` 前缀；后端需保持运行。

## 首次初始化数据库

已有可用数据库时跳过本节。本节仅用于新建的本地开发库：示例数据脚本会清空并重建用户、角色、菜单等数据，不能对已有业务数据的数据库执行。

当前 Rust 仓库未包含建表脚本，首次初始化需要借助同级的 `D:\case\south-admin-fastApi` 项目创建表，再导入它的示例数据。该项目只在初始化时使用，之后可以单独运行 Rust 服务。

### 1. 创建空数据库

打开 MySQL 安装时提供的命令行客户端，或在能找到 `mysql` 命令的 PowerShell 中执行：

```powershell
mysql -h 127.0.0.1 -P 3306 -u root -p
```

根据提示输入 MySQL 密码。进入 `mysql>` 后执行以下 SQL：

```sql
CREATE DATABASE south_admin CHARACTER SET utf8mb4;
EXIT;
```

如果提示数据库已存在，先确认它的用途和数据，不要继续向它导入示例数据。使用其他库名时，将本节及 `config.yaml` 中的 `south_admin` 一并替换。

### 2. 创建表

按照 [uv 官方安装说明](https://docs.astral.sh/uv/getting-started/installation/) 安装 uv。Windows 也可以在 PowerShell 中执行：

```powershell
winget install --id=astral-sh.uv -e
```

安装后重新打开 PowerShell，进入 FastAPI 项目并安装它需要的 Python 和依赖：

```powershell
cd D:\case\south-admin-fastApi
uv python install 3.14
uv sync
if (-not (Test-Path config.yaml)) {
    Copy-Item config.yaml.example config.yaml
}
notepad config.yaml
```

在该项目的配置文件中，将 `database.url` 改为刚创建的数据库连接，保留模板的其他配置，例如：

```yaml
database:
  url: "mysql+aiomysql://root:your_password@127.0.0.1:3306/south_admin?charset=utf8mb4"
```

这里填写的是 FastAPI 项目的连接串，密码中的 `@`、`#`、`/` 等 URL 保留字符需要百分号编码。Rust 项目的 `config.yaml` 仍按第 3 步使用独立字段填写密码原值。

保存后，在 FastAPI 项目目录执行建表命令：

```powershell
uv run python -c "import asyncio; from core.database import create_tables; asyncio.run(create_tables())"
```

命令正常结束后继续下一步，无需启动 FastAPI 服务。

### 3. 导入示例账号和菜单

重新连接 MySQL：

```powershell
mysql -h 127.0.0.1 -P 3306 -u root -p --default-character-set=utf8mb4 south_admin
```

在 `mysql>` 中执行，路径使用正斜杠：

```sql
SOURCE D:/case/south-admin-fastApi/database/init.sql;
SELECT username FROM sys_user;
EXIT;
```

导入成功后应能查询到 `admin` 和 `user1`。

### 4. 设置示例账号密码

在刚初始化的开发库中，将两个示例账号的密码设置为 `admin123`。在 PowerShell 中执行，连接信息使用上一步 FastAPI 项目的 `config.yaml`：

```powershell
cd D:\case\south-admin-fastApi
@'
import bcrypt
from sqlalchemy import text
from config.database import sync_engine

password_hash = bcrypt.hashpw(b"admin123", bcrypt.gensalt()).decode()
with sync_engine.begin() as connection:
    connection.execute(
        text("UPDATE sys_user SET password = :password WHERE username IN ('admin', 'user1')"),
        {"password": password_hash},
    )
sync_engine.dispose()
print("Example account passwords configured")
'@ | uv run python -
```

看到 `Example account passwords configured` 后，回到[配置数据库连接](#3-配置数据库连接)继续操作。正式使用前请修改示例账号密码。

## 添加数据库字段

新增字段需要同时修改 Rust 代码和数据库迁移文件。SQLx 会自动执行迁移 SQL，不会根据结构体推断数据库结构。

例如，要给用户添加一个允许为空的昵称字段：

1. 在 `migrations/` 新建 `202612160001_add_user_nickname.sql`，保存为 UTF-8（无 BOM）编码和 LF 换行，内容为：

   ```sql
   ALTER TABLE sys_user ADD COLUMN nickname VARCHAR(100) NULL;
   ```

2. 在对应 Rust 数据结构中添加 `nickname: Option<String>`，并同步调整相关查询、新增和编辑代码。
3. 执行 `cargo run --locked` 重新编译并启动，程序会先执行这份 SQL，再开始提供接口。

以上仅为示例，当前项目没有添加昵称字段。文件名开头是唯一的版本号，后续迁移使用比已有版本更大的数字，例如 `202612160002_说明.sql`。

已经成功执行的迁移文件不要修改、重命名或删除，需要调整时添加新文件。SQLx 会核对执行记录与文件校验和，不一致时停止启动。迁移文件在编译时嵌入程序，部署时需要使用重新编译的可执行文件。

首次向已有数据库应用迁移前，核对字段是否已经存在，并在独立测试库验证。MySQL 的结构变更可能隐式提交，失败后要先检查实际表结构和执行记录，不能假定所有语句已回滚，也不要直接删除记录重试。详细约定见[迁移文件说明](migrations/README.md)。

## 其他配置（按需设置）

以下选项在启动前通过 PowerShell 设置，默认情况下不用填写：

| 环境变量 | 默认值 | 用途 |
| --- | --- | --- |
| `BIND_ADDR` | `127.0.0.1:8000` | 服务监听的地址和端口 |
| `JWT_ALGORITHM` | `HS256` | 登录凭证签名算法，也支持 `HS384`、`HS512` |
| `JWT_EXPIRE_MINUTES` | `1440` | 登录凭证有效时长，单位为分钟，必须为正整数 |
| `READONLY_ENABLED` | 关闭 | 设置为 `1` 开启只读模式，设置为 `0` 关闭 |

例如，默认端口被占用时，可以在已设置 JWT 密钥的窗口换用 `8001`：

```powershell
$env:BIND_ADDR = '127.0.0.1:8001'
cargo run --locked
```

此时访问地址也改为 `http://127.0.0.1:8001/`。如果同时使用前端，需要同步修改前端 `.env.development` 中的代理目标并重启前端。

只读模式允许查询和登录，其他写入操作会返回只读提示。数据库用户需要对业务表拥有相应的读写权限，操作日志使用 `sys_log` 表。

## 常见问题

| 遇到的情况 | 处理方法 |
| --- | --- |
| 找不到 `cargo`、`rustup` 命令 | 先安装 Rust，再关闭并重新打开 PowerShell |
| `linker link.exe not found` 或缺少 Windows SDK | 安装或修改 Visual Studio C++ 生成工具，勾选“使用 C++ 的桌面开发”，完成后重新打开 PowerShell |
| 找不到 `mysql` 命令 | 使用 MySQL 安装时提供的命令行客户端，或将 MySQL 安装目录下的 `bin` 加入系统 `Path` 后重新打开 PowerShell |
| 无法读取 `config.yaml` | 确认文件名不是 `config.yaml.txt`，且在 `D:\case\south-admin-rust` 目录运行命令 |
| `config.yaml` 格式或字段无效 | 对照示例检查字段名、缩进、引号和端口；该文件只填写 `database` 配置 |
| 提示缺少 `JWT_SECRET` 或密钥为空 | 在执行 `cargo run --locked` 的同一个窗口中先设置 `$env:JWT_SECRET` |
| 数据库连接失败 | 确认 MySQL 在运行，检查 `config.yaml` 中的地址、端口、账号、密码、库名及账号权限 |
| 数据库迁移失败 | 检查数据库账号的建表和结构修改权限，核对迁移 SQL、当前表结构及 `_sqlx_migrations` 记录；不要修改已执行文件 |
| 服务已启动，但登录或查询失败 | 确认库内已创建所需表、导入账号，检查服务终端中的报错；空库不能直接用于登录 |
| 端口 `8000` 被占用 | 关闭占用端口的服务，或按上方说明更换 `BIND_ADDR` |
| 打开后只看到 `Hello World` | 这是后端检查地址，后台页面请另外启动前端项目 |
| 返回 HTTP 200，但业务码为 `401` 或 `403` | `401` 表示登录失效，需要重新登录；`403` 表示当前账号没有操作权限 |

## 项目结构

```text
south-admin-rust/
├── src/
│   ├── main.rs             # 服务启动入口
│   ├── config.rs           # 读取数据库配置
│   ├── api/                # 路由、统一响应及参数处理
│   ├── auth/               # 登录、凭证及密码校验
│   ├── users/              # 用户管理
│   ├── roles/              # 角色管理
│   ├── menu/               # 菜单管理
│   ├── permissions/        # 权限管理
│   ├── articles/           # 文章管理
│   ├── dashboard/          # 数据总览
│   ├── audit/              # 操作日志
│   ├── middleware/         # 只读模式和请求审计
│   └── db/                 # 数据库辅助操作
├── migrations/             # 启动时自动执行的数据库迁移文件
├── build.rs                # 迁移目录变动时触发重新编译
├── config.yaml             # 本机数据库配置，不入库
├── config.example.yaml     # 数据库配置模板
├── Cargo.toml              # 项目信息和依赖
├── Cargo.lock              # 固定依赖版本
└── rust-toolchain.toml     # 固定 Rust 版本
```

## 开发检查

修改代码后，在项目根目录执行：

```powershell
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

只读与审计的 MySQL 集成测试需要单独的测试库，使用业务库以外的数据库后执行：

```powershell
$env:AUDIT_TEST_DATABASE_URL = 'mysql://username:password@127.0.0.1:3306/south_admin_audit_test'
cargo test --locked rejected_writes_are_audited_without_running_the_handler -- --ignored
```

这里的环境变量只用于集成测试，日常启动仍通过 `config.yaml` 配置数据库。
