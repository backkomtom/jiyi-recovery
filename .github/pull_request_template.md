## 变更说明

<!-- 简述本 PR 的目的、实现方式与影响范围。
PR 和提交历史通常公开，请检查作者邮箱、附件和日志。
隐私请求与漏洞报告请使用私密渠道 https://github.com/backkomtom/jiyi-recovery/blob/main/SECURITY.md
-->

## 检查清单

- [ ] 我已阅读并遵守 [贡献指南](https://github.com/backkomtom/jiyi-recovery/blob/main/CONTRIBUTING.md)。提交代码时，著作权仍归贡献者，维护者依[《用户协议》第 5.5 条](https://github.com/backkomtom/jiyi-recovery/blob/main/assets/legal/agreement.txt)获得包含商业再许可权的独立许可。
- [ ] 改动只包含必要的源码或文档，不包含真实磁盘镜像、个人信息、密钥或构建产物
- [ ] 已运行相关检查（或说明未运行原因）：
  - [ ] `cargo fmt --all -- --check`
  - [ ] `cargo clippy --workspace --lib --bins --locked --no-deps -- -D warnings`
  - [ ] `JIYI_TEST_RENDERER=cpu cargo test --workspace --locked -- --test-threads=1`
- [ ] 若修改依赖或构建特性，已运行 `cargo xtask notices` 并更新 `assets/legal/third-party-full.txt`
- [ ] 若修改用户协议、隐私政策、第三方声明、字体或图标，已核对版本号、许可与署名要求

## 关联 Issue

<!-- 例如：Closes #123 -->
