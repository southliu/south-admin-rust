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

### 2. 启动服务

在 PowerShell 中执行：

```powershell
cd D:\case\south-admin-rust
cargo run --locked
```

第一次启动会下载依赖并编译，耗时可能较长。`--locked` 表示使用项目锁定的依赖版本。

连接数据库后，程序先执行待应用的数据库迁移，成功后才启动 HTTP 服务。迁移执行记录保存在 `_sqlx_migrations` 表中，重复启动不会重复执行已成功应用的版本。数据库账号需要创建和读写该记录表的权限，以及各迁移 SQL 所需的权限。

完整测试、日志索引与保留策略、带架构校验的镜像构建步骤见[验证与运维](docs/operations.md)。批量删除和角色/菜单关联列表单次最多接收 10000 项，非法字段按约定返回 HTTP 422 和业务码 422。

看到下面这行输出，说明服务已经开始监听：

```text
South Admin API listening on http://127.0.0.1:8000
```

保持该窗口打开。需要停止服务时，在窗口中按 `Ctrl+C`。修改 `config.yaml` 后也需要停止并重新启动服务。

### 3. 打包命令

```powershell
cargo build --release --locked
```

产物：target/release/south-admin-rust

## Docker部署到服务器

服务器上不需要源码，只上传镜像文件、`docker-compose.yaml` 和 `config.yaml`。在本机构建镜像并导出，上传后在服务器加载运行；服务器需安装 Docker 和 Compose 插件。

### 1. 本地构建并导出镜像

在项目根目录执行。先删除上次导出的文件，文件不存在时不报错；删除命令按所用终端选择一条，删掉另一条：

```shell
# macOS / Linux
rm -f south-admin-rust-v1.tar
# PowerShell
Remove-Item south-admin-rust-v1.tar -ErrorAction SilentlyContinue

docker build --platform linux/amd64 -t south-admin-rust:v1 .
docker image inspect south-admin-rust:v1 --format '{{.Os}}/{{.Architecture}}'
docker save south-admin-rust:v1 -o south-admin-rust-v1.tar
```

先删除再构建，构建失败时就不会留下旧文件，避免把旧文件误传到服务器。

上面的构建命令对应 x86_64 服务器（在服务器执行 `uname -m` 显示 `x86_64`）。在 Apple 芯片的 Mac 上这是模拟编译，耗时明显更长；`--build-arg` 指定国内镜像源，避免因访问 crates.io 太慢而失败。

**构建失败时不要继续导出。** 构建报错（例如 `exit code: 101`、`failed to solve`）后，标签仍指向旧镜像，这时执行 `docker save` 导出的就是旧镜像。`docker image inspect` 那一行必须显示 `linux/amd64` 才能导出。服务器是 ARM 架构时，去掉 `--platform linux/amd64`，并确认显示的是 `linux/arm64`。

导出的镜像文件约 35 MB。

### 2. 服务器加载镜像

将 `south-admin-rust-v1.tar` 上传到服务器 `/home/`，然后加载：

```bash
docker load -i /home/south-admin-rust-v1.tar
docker images | grep south-admin-rust
```

### 3. 准备配置文件和网络

将本仓库的 `docker-compose.yaml` 上传到服务器 `/home/south-admin-rust/`，并在同一目录准备 `config.yaml`。配置格式与 FastAPI 项目一致，可以直接沿用它的 `config.yaml`，写法参考 `config.example.yaml`：

- `database.url`：数据库连接串，形如 `mysql+aiomysql://用户名:密码@主机:端口/库名`。密码中的 `@`、`#`、`/` 等 URL 保留字符需要百分号编码；数据库也是 `app-net` 网络中的容器时，主机名填该容器名。
- `jwt.secret_key`：登录凭证的签名密钥，不能为空。`algorithm` 支持 `HS256`、`HS384`、`HS512`，`access_token_expire_minutes` 是凭证有效时长（分钟），这两项省略时分别为 `HS256` 和 `1440`。
- `readonly.enabled`：只读模式开关，见下文。

只读模式由 `readonly.enabled` 控制，写法与 FastAPI 项目一致：设为 `1` 时只允许登录和查询，其余写请求返回 HTTP 200 和业务码 `500`；为其他值或省略该段时不生效。修改后重启服务生效。

`app-net` 使用现有外部网络，Compose 不负责创建或删除它；若网络尚不存在，先执行：

```bash
docker network create app-net
```

### 4. 启动服务

```bash
cd /home/south-admin-rust
test -f config.yaml
docker compose config --quiet
docker compose up -d

# 查看容器状态和日志
docker compose ps
docker compose logs --tail=100 south-admin-rust

# 校验服务，应返回 {"message":"Hello World"}
curl http://127.0.0.1:8000/
```

容器内服务监听 `0.0.0.0:8000`，宿主机只映射到 `127.0.0.1:8000`，对外访问统一经过 Nginx。

### 5. 更新与日常管理

更新时重新构建、导出并加载镜像，再在部署目录执行 `docker compose up -d`。修改 `config.yaml` 后执行 `docker compose restart south-admin-rust`。

```bash
# 实时查看日志
docker compose logs -f south-admin-rust

# 停止并删除 Compose 容器，保留外部 app-net 网络和宿主机配置文件
docker compose down
```

### 6. 配置 Nginx

Nginx 容器在 `app-net` 网络中时，上游地址使用 `south-admin-rust:8000`。前端生产包的接口地址是 `/api`，而 Rust 服务的路由不带 `/api` 前缀，转发时需要去掉：

```nginx
location /api/ {
    proxy_pass http://south-admin-rust:8000/;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-Proto $scheme;
}
```

```bash
docker exec nginx-app nginx -t
docker exec nginx-app nginx -s reload
```

## 常见问题

| 遇到的情况 | 处理方法 |
| --- | --- |
| 找不到 `cargo`、`rustup` 命令 | 先安装 Rust，再关闭并重新打开 PowerShell |
| `linker link.exe not found` 或缺少 Windows SDK | 安装或修改 Visual Studio C++ 生成工具，勾选“使用 C++ 的桌面开发”，完成后重新打开 PowerShell |
| 找不到 `mysql` 命令 | 使用 MySQL 安装时提供的命令行客户端，或将 MySQL 安装目录下的 `bin` 加入系统 `Path` 后重新打开 PowerShell |
| 无法读取 `config.yaml` | 确认文件名不是 `config.yaml.txt`，且在 `D:\case\south-admin-rust` 目录运行命令 |
| `config.yaml` 格式或字段无效 | 对照示例检查字段名、缩进和引号；该文件只填写 `database`、`jwt` 和 `readonly` 配置，格式与 FastAPI 项目一致 |
| 提示 `config.yaml` 中 `database.url` 无效 | 连接串需形如 `mysql://用户名:密码@主机:端口/库名`，用户名、主机、端口（1–65535）和库名不能缺失；密码中的保留字符要百分号编码 |
| 提示 `config.yaml` 中 `jwt.secret_key` 不能为空 | 在 `config.yaml` 中填写 `jwt.secret_key`，值不能为空，保存后重新启动 |
| 提示 `config.yaml` 中 `jwt.algorithm` 或 `jwt.access_token_expire_minutes` 不合法 | 算法只能是 `HS256`、`HS384`、`HS512`，有效时长必须是大于 0 的整数（分钟） |
| 提示“系统处于只读模式，仅允许查询和登录操作” | `config.yaml` 中 `readonly.enabled` 为 `1`，改为 `0` 后重启服务 |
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
│   ├── config.rs           # 读取数据库、登录密钥和只读模式配置
│   ├── api/                # 路由、统一响应及参数处理
│   ├── auth/               # 登录、凭证及密码校验
│   ├── system/             # /system 路由下的系统管理模块
│   │   ├── users/          # 用户管理
│   │   ├── roles/          # 角色管理
│   │   ├── menu/           # 菜单管理
│   │   ├── permissions/    # 权限管理
│   │   └── audit/          # 操作日志
│   ├── content/            # /content 路由下的内容模块
│   │   └── articles/       # 文章管理
│   ├── dashboard/          # 数据总览
│   ├── middleware/         # 只读模式和请求审计
│   └── db/                 # 数据库辅助操作
├── migrations/             # 启动时自动执行的数据库迁移文件
├── build.rs                # 迁移目录变动时触发重新编译
├── Dockerfile              # 构建后端镜像
├── .dockerignore           # 构建镜像时排除的文件
├── docker-compose.yaml     # 服务器部署配置
├── config.yaml             # 本机数据库和登录密钥配置，不入库
├── config.example.yaml     # 数据库和登录密钥配置模板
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

日常启动通过 `config.yaml` 配置数据库和登录密钥，这里的环境变量只用于集成测试。
