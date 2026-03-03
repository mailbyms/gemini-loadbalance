# 多阶段构建：构建阶段
FROM rust:1.83-alpine AS builder

# 安装构建依赖
RUN apk add --no-cache musl-dev

WORKDIR /build

# 复制Cargo配置
COPY Cargo.toml Cargo.lock ./

# 创建空的src目录（用于缓存依赖）
RUN mkdir src && \
    echo "fn main() {}" > src/main.rs

# 构建依赖（利用Docker缓存层）
RUN cargo build --release && \
    rm -rf src

# 复制实际源代码
COPY src ./src

# 构建应用
RUN touch src/main.rs && \
    cargo build --release && \
    strip /build/release/gemini-loadbalance

# 运行阶段：使用最小的基础镜像
FROM alpine:3.19

# 安装CA证书（用于HTTPS请求）
RUN apk add --no-cache ca-certificates

# 创建非root用户
RUN addgroup -g 1000 app && \
    adduser -D -u 1000 -G app app

WORKDIR /app

# 从构建阶段复制二进制文件
COPY --from=builder /build/release/gemini-loadbalance /app/

# 切换到非root用户
USER app

# 暴露端口
EXPOSE 3000

# 设置环境变量
ENV RUST_LOG=info

# 健康检查
HEALTHCHECK --interval=30s --timeout=3s --start-period=5s --retries=3 \
    CMD wget --no-verbose --tries=1 --spider http://localhost:3000/health || exit 1

# 启动应用
CMD ["./gemini-loadbalance"]
