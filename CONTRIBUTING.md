# 参与贡献

感谢您关注辑佚数据恢复。提交贡献前，请阅读以下约定。

## 许可与授权（重要）

本项目原创部分按 [PolyForm Noncommercial License 1.0.0](LICENSE) 授权，源代码公开但限制商业使用。详见 [用户协议](assets/legal/agreement.txt) 第五条与 [NOTICE](NOTICE)。

除非您与维护者另有书面约定，**您向本项目提交的代码贡献（包括 Pull Request、补丁、代码片段）视为按 PolyForm Noncommercial License 1.0.0 授权，并同时授予维护者一项非独占、永久、全球范围、免许可费且可再许可的权利，允许维护者以 PolyForm Noncommercial License 1.0.0 及维护者另行提供的商业授权条款使用、复制、修改、分发和再许可该贡献。**

**贡献的著作权仍归贡献者。** 上述向维护者授予的权利是一项独立许可。维护者仅在授权范围内使用贡献，条款更新不自动撤回既有授权。第三方材料仍适用各自许可。

**本仓库的 PR、评论、附件及提交历史通常公开。** 请核对提交作者信息和邮箱，按需使用 GitHub 提供的隐私邮箱。隐私请求请发至 ibackkomtom@outlook.com，详情见[隐私政策](assets/legal/privacy.txt)。

提交贡献即表示您确认：

- 贡献为您原创，或您已获得足够权利按上述方式授权；
- 贡献不包含您无权授权的第三方代码、密钥、个人信息或他人数据；
- 您理解维护者可能将贡献纳入以其他许可（包括商业许可）发布的版本。

如您不接受上述授权方式，请不要提交代码贡献，可改为通过 GitHub Issues 提出建议或问题（问题描述不适用上述代码贡献授权）。

## 提交前检查

```sh
cargo build --locked -p jiyi-cli --target-dir target
JIYI_TEST_RENDERER=cpu cargo test --workspace --locked -- --test-threads=1
```

- 使用合成样本进行测试，**不要**提交真实磁盘镜像、会话、恢复文件、日志或截图；
- 不要提交签名私钥、`dist/`、`target/`、`.DS_Store` 或其他构建产物（见 `.gitignore`）；
- 涉及安全或隐私问题请勿公开提交 Issue，请按 [SECURITY.md](SECURITY.md) 的私密渠道报告；
- 保持版本号不变，除非维护者明确要求更新版本。

## 行为准则

请尊重其他参与者，围绕技术与事实讨论；不要提交侵权、违法、恶意代码或侵犯他人隐私的内容。
