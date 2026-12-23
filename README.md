# 降智测试 · Codex Proxy RS

在 Codex Proxy RS 的插件管理页中，按账号手动测试、批量测试或定时巡检。插件通过宿主 SDK 列出账号、选择客户端 Key、调用模型和保存历史，无需把上游密钥写进仓库。

| 检测方式 | 观察什么 | 如何解读 |
| --- | --- | --- |
| 糖果题 | 固定题目的回答 | 检查独立数字 `21`，请求失败不算答错。 |
| 鹈鹕绘图 | 生成的 SVG / HTML | 在沙箱中预览，人工对比画面；不自动给画质打分。 |
| 音频快检 | 0.5 秒合成 WAV 探测 | 区分接受输入、明确拒收与无法判断。 |

单次结果不能证明模型身份或能力变化。巡检默认关闭；实际测试会消耗所选账号的额度。管理页面可能显示账号名称、邮箱及历史回答，请限制访问权限。

## 构建与测试

插件版本 **1.1.4**。宿主约束以 [plugin.json](plugin.json) 为准（`>=3.66.1-rc.2, <4.0.0`）。此副本使用独立插件 ID `community.degradation-test`，不会自动接管其他发布者的实例和历史。

以下命令以 Linux 本机构建为例，使用 Rust 1.99.1 或更新版本、Node.js 24 和 pnpm 11。后端依赖固定到 [公开版 SDK](https://github.com/zyycn/codex-proxy-rs/tree/6481662f93f88dc9afe699d9507b7df8c063b11c/backend/crates/gateway-plugin/sdk)，无需本地 SDK 目录。

```sh
cd frontend
pnpm install --frozen-lockfile
pnpm build
cd ../backend
cargo test --locked
cargo build --release --locked
cd ..
```

按照 [上游 CLI 文档](https://github.com/zyycn/codex-proxy-rs/tree/v3.66.0/backend/apps/plugin-cli) 安装 `cpr-plugin`。从项目根目录运行：

```sh
cpr-plugin package \
  --manifest plugin.json \
  --binary backend/target/release/degradation-test \
  --target "$(rustc -vV | sed -n 's/^host: //p')" \
  --resource-map web=frontend/dist \
  --output-dir dist
```

将生成的安装包导入宿主，选择已启用的客户端 Key 和可用模型，先手动测试一个账号。目标架构须与运行宿主一致。前端依赖宿主的 `window.codexProxyPlugin` 桥接接口，不是可独立运行的网站。

## 可选：中转服务时间段

[gateway.py](gateway.py) 是独立的本机网关，不会随插件安装。它按北京时间控制 API 服务窗口，并通过 Unix 套接字与插件同步时段。未连接网关时，时段管理会提示不可用，巡检使用插件自身的备用时间设置。测试网关可在带时区数据的 Linux、Python 3.12 下执行 `python3 test_gateway.py`，仅使用回环连接和临时文件。

如需部署网关，须自行配置 systemd socket 激活和访问权限：

- 让 systemd 通过文件描述符 3 传入一个私有 Unix 流套接字，并用 `StateDirectory=` 提供状态目录。只允许授权的插件进程访问控制套接字。
- 插件进程读取 `CPR_RELAY_SOCKET`，默认路径为 `/run/cpr-relay/control.sock`。若宿主在容器内，需让该路径在容器内可见。
- 在网关服务的环境中分别设置 `CPR_LISTEN_PORT` 和 `CPR_UPSTREAM_PORT`，取值为两个不同的有效端口。网关仅监听并连接 `127.0.0.1`，不能代替认证和 TLS。
- 仅将需要时段控制的流量转发给网关。启用前核对暂停窗口和每日浮动，暂停会影响正在进行的流式请求。

## 许可与来源

本项目采用 [GPL-3.0-only](LICENSE)。糖果题、判定逻辑和部分界面样式参考 [Nanboom233/codex-candy-eval](https://github.com/Nanboom233/codex-candy-eval) 及 Sub2API 实现。保留原许可文本：[糖果测试](LICENSE.candy-upstream)、[上游](LICENSE.upstream)、[界面](LICENSE.ui)。[宿主 SDK](https://github.com/zyycn/codex-proxy-rs) 和 [UI 组件库](https://github.com/zyycn/codex-proxy-ui) 遵循各自的许可。
