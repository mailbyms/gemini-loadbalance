# Gemini API 负载均衡代理

一个带有负载均衡功能的Gemini API HTTP代理服务器，支持多密钥管理和智能请求分发。

## 功能特性

- **多密钥负载均衡**: 智能地将请求分发到多个API密钥
- **RPM限制**: 精确控制每分钟请求数（滑动窗口算法）
- **RPD限制**: 每日请求限额，太平洋时间午夜自动重置（自动处理PST/PDT夏令时）
- **互斥访问**: 同一密钥同一时间只能处理一个请求
- **请求排队**: 所有密钥不可用时自动排队等待
- **请求追踪**: 每个请求自动分配递增ID，便于日志追踪
- **后端标识**: 响应头 `X-Backend-Server` 显示使用的密钥索引
- **监控端点**: 实时查看密钥使用状态

## 技术特点

- **异步高性能**: 基于 `tokio` 和 `axum` 构建，充分利用异步IO
- **零拷贝优化**: 使用 `bytes::Bytes` 避免不必要的数据复制
- **超时保护**: 多层超时配置（连接、请求、响应），防止慢速请求占用资源
- **HTTP/2连接池**: 连接复用，减少建立连接开销
- **优雅关闭**: 支持SIGTERM和Ctrl+C信号，等待当前请求完成后再退出

## 配置文件

创建 `config.toml` 文件：

```bash
cp config.toml.example config.toml
# 编辑 config.toml，填入你的 API 密钥
```

```toml
# 服务器监听端口（默认: 3000）
server_port = 3000

# Gemini API 基础URL
gemini_base_url = "https://generativelanguage.googleapis.com"

# 请求超时时间（毫秒）
request_timeout = 30000

# 每分钟请求限制（所有密钥共享）
rpm_limit = 15

# 每日请求限制（所有密钥共享）
rpd_limit = 1500

# API密钥数组
api_keys = [
    "your_api_key_here",
    "another_api_key",
]
```

### 配置说明

| 字段 | 说明 | 默认值 |
|------|------|--------|
| `server_port` | 代理服务器监听端口 | 3000 |
| `gemini_base_url` | Gemini API 基础URL | https://generativelanguage.googleapis.com |
| `request_timeout` | 请求超时时间（毫秒） | 30000 |
| `rpm_limit` | 每分钟请求限制（所有密钥共享） | 15 |
| `rpd_limit` | 每日请求限制（所有密钥共享） | 1500 |
| `api_keys` | API密钥数组 | - |

## 使用方法

### 1. 启动服务

**本地运行**
```bash
cargo run
```

或指定配置文件路径：

```bash
CONFIG_PATH=/path/to/config.toml cargo run
```

### 2. 发送请求

将原本发送到Gemini API的请求转发到代理服务器：

```bash
# 原始请求（直接调用Gemini API）
curl -X POST "https://generativelanguage.googleapis.com/v1beta/models/gemini-pro:generateContent?key=YOUR_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{...}'

# 通过代理
curl -X POST "http://localhost:3000/v1beta/models/gemini-pro:generateContent?key=PLACEHOLDER" \
  -H "Content-Type: application/json" \
  -d '{...}'
```

**注意**: `key` 参数可以设置为任意值（如 `PLACEHOLDER`），代理会自动替换为可用的API密钥。

### 3. 监控端点

**健康检查**
```bash
curl http://localhost:3000/health
# 返回: OK
```

**统计信息**
```bash
curl http://localhost:3000/stats
```

返回示例：
```json
{
  "total_keys": 2,
  "available_count": 2,
  "disabled_count": 0,
  "rate_limited_count": 0,
  "keys": [
    {
      "index": 0,
      "rpm_count": 5,
      "rpd_count": 120,
      "rpd_limit": 1500,
      "status": "Available",
      "last_used": 1704123456,
      "available_permits": 1
    }
  ]
}
```

### 4. 响应头

代理会在响应中添加 `X-Backend-Server` 头部，显示处理该请求的密钥索引：

```
X-Backend-Server: 0
```

这有助于追踪和调试请求分发的具体情况。

## 负载均衡策略

代理使用**加权最少连接**算法选择密钥：

1. 筛选可用密钥（未达到RPM/RPD限制）
2. 选择当前使用次数最少的密钥
3. 相等权重时随机选择（避免热点）

## 项目结构

```
gemini-loadbalance/
├── Cargo.toml              # 项目依赖配置
├── Dockerfile              # Docker镜像构建
├── docker-compose.yml      # Docker Compose编排
├── config.toml.example     # 配置文件模板
├── config.toml             # 配置文件（需自行创建）
├── src/
│   ├── main.rs             # 程序入口
│   ├── config.rs           # 配置解析
│   ├── error.rs            # 错误类型定义
│   ├── proxy.rs            # HTTP代理处理
│   └── key_manager/
│       ├── mod.rs          # 模块导出
│       ├── state.rs        # 密钥状态追踪
│       ├── selector.rs     # 负载均衡选择器
│       └── pool.rs         # 密钥池管理
└── README.md               # 本文件
```

## Docker 部署

### 使用 Docker

构建镜像：

```bash
docker build -t gemini-loadbalance:latest .
```

运行容器：

```bash
docker run -d \
  --name gemini-loadbalance \
  -p 3000:3000 \
  -v $(pwd)/config.toml:/app/config.toml:ro \
  -e RUST_LOG=info \
  gemini-loadbalance:latest
```

### 使用 Docker Compose（推荐）

1. 复制配置文件：

```bash
cp config.toml.example config.toml
# 编辑 config.toml，填入你的 API 密钥
```

2. 启动服务：

```bash
docker-compose up -d
```

3. 查看日志：

```bash
docker-compose logs -f
```

4. 停止服务：

```bash
docker-compose down
```

### Docker 环境变量

| 变量 | 说明 | 默认值 |
|------|------|--------|
| `RUST_LOG` | 日志级别 | info |
| `CONFIG_PATH` | 配置文件路径 | /app/config.toml |

### 镜像特性

- **多阶段构建**: 最小化最终镜像大小（约10MB）
- **非root用户运行**: 提高安全性
- **健康检查**: 自动监控服务状态
- **CA证书**: 支持HTTPS请求

## 日志示例

默认日志级别（info）下，每个请求都有唯一的请求ID：

```
============================================================
[请求#0] 客户端请求: POST /v1beta/models/gemini-pro:generateContent
[请求#0] 查询参数: Some("key=PLACEHOLDER")
[请求#0] 使用密钥[0] 处理请求
[请求#0] -----------------------------------------------------------
[请求#0] 转发到上游: POST https://generativelanguage.googleapis.com/...
[请求#0] 请求Body大小: 1234 bytes
[请求#0] 发送上游请求...
[请求#0] -----------------------------------------------------------
[请求#0] 上游响应状态: 200 OK
[请求#0] 读取上游响应Body...
[请求#0] 上游响应Body大小: 6587 bytes
[请求#0] -----------------------------------------------------------
[请求#0] 返回客户端: 状态=200 OK, Body大小=6587 bytes
[请求#0] ============================================================
```

设置 `RUST_LOG=debug` 可以查看更详细的header信息。

## 开发

### 运行测试

```bash
cargo test
```

### 构建发布版本

```bash
cargo build --release
```

### 日志级别

通过环境变量设置：

```bash
# 默认info级别
cargo run

# debug级别（查看详细headers）
RUST_LOG=debug cargo run

# warn级别（只看警告和错误）
RUST_LOG=warn cargo run
```

## 依赖项

- `axum`: HTTP服务器框架
- `tokio`: 异步运行时
- `reqwest`: HTTP客户端
- `serde`: 序列化/反序列化
- `toml`: 配置文件解析
- `tracing`: 结构化日志记录
- `bytes`: 高效字节缓冲区
- `tower-http`: HTTP中间件（超时等）
- `chrono-tz`: 时区处理（支持太平洋时间夏令时）
