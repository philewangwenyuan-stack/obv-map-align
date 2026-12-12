# 数字平台 JWT · SecurityKey

将数字平台 JwtOptions 中 SecurityKey 的值填入同目录的 `digital-jwt-key` 文件。新检出项目时请自行创建该文件。

只填一行密钥原文，使用 UTF-8 无 BOM，至少 32 字节。不要在密钥文件中写标题、引号、注释或 `SecurityKey=` 前缀。

本说明会提交到 Git，请将真实密钥只保存在密钥文件中。部署步骤见 [JWT 接入说明](../docs/digital-jwt.md)。