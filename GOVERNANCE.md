# 项目治理 · Governance

## 维护模式

CC Flash 目前采用**单一维护者 + 社区贡献**模式：

- 维护者：[@bdpqlhk](https://github.com/bdpqlhk)（见 [MAINTAINERS.md](MAINTAINERS.md)）
- 维护者负责 Issue 分流、PR 审核、合并、发版、安全响应与仓库设置。
- 贡献者通过 Issue/PR 参与；没有 CLA，提交即按 [MIT](LICENSE) 授权。

## 决策

- 日常修复与小功能：维护者在 PR 中审核，必要时在 Issue 里讨论。
- 影响范围、安全模型、发版流程、API 兼容性的变更：先在 Issue 中说明方案，维护者拍板。
- 项目范围红线（不做分片上传、不做双向同步、保持轻量）见 [README](README.md) 与 [docs/ROADMAP.md](docs/ROADMAP.md)；超出范围的建议会被标记为“暂不做”，但欢迎讨论替代方案。

## PR 审核

- 至少一名维护者审核；维护者自己的 PR 由维护者自查并在 PR 中写明验证方式。
- 审核重点：正确性、安全性、跨端影响、测试/文档同步、是否夹带密钥或个人数据。
- 详见 [CONTRIBUTING.md](CONTRIBUTING.md) 与 [.github/PULL_REQUEST_TEMPLATE.md](.github/PULL_REQUEST_TEMPLATE.md)。

## 发版

发版由维护者执行，使用项目脚本 [scripts/release.sh](scripts/release.sh)，详见 [docs/RELEASING.md](docs/RELEASING.md)。贡献者不需要持有签名证书或发布密钥。

## 成为维护者

持续贡献、熟悉安全模型与跨端测试的贡献者，可由现任维护者邀请成为维护者。新增维护者需在 [MAINTAINERS.md](MAINTAINERS.md) 记录。

## 行为与冲突

所有参与者在 [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) 下交流。维护者有责任执行行为准则；治理争议由维护者公开说明理由并在 Issue/PR 中留痕。

## 变更治理

本文件可由维护者通过 PR 修改；重大治理变更需在 Issue 中公开讨论至少 7 天。
