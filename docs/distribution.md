# 更新与商店的分发

主程序的更新清单、插件商店的目录都有官方签名，GitHub 和 CNB 各放一份。程序先验签再使用，从哪里下载不影响安全。协议见插件仓库的 [docs/protocol.md](https://github.com/perfree/deskglaze-plugins/blob/main/docs/protocol.md)，商店一侧见那边的 docs/maintain.md。

`release.conf` 全部留空时，程序和以前一样只用 GitHub；四项都配好之后才启用新的做法，也才能发版（`release.yml` 会检查）。

## 第一次启用

顺序不能颠倒：**清单先上线，再发布会读它的程序**。

1. CNB 建组织和两个公开仓库 `ORG/deskglaze`、`ORG/deskglaze-plugins`，各初始化 `main` 分支和 README（写明是镜像、上游地址）。不要绑定付费预算
2. 两个仓库各建一个访问令牌，只给 `repo-release` 读写
3. 生成两对密钥，主程序和商店分开：在插件仓库运行 `node tools/keygen.mjs 仓库外的文件`。私钥离线备份
4. 本仓库建 Environment `app-release`，只允许 `main` 分支和 `v*` 标签，放 Secret `CNB_TOKEN`、`APP_SIGNING_KEY_B64`；设置仓库变量 `CNB_REPO`
5. 填 `release.conf`，运行 `node tools/release/distribute.mjs --gate` 检查
6. 先按插件仓库的手册发布商店目录
7. 对**现有的** v0.2.3 手动运行 `distribute`：发布或补传，标签 `v0.2.3`，勾上「第一次发布」。不登录打开 CNB 上的 `app-v1.json` 确认能下载
8. 改版本号，打标签发版。`release.yml` 会依次：检查配置 → 测试和构建 → 用五个旧版本的代码验包 → 发布到 GitHub → 镜像并签发

打不开 GitHub 的旧版用户收不到这次更新，要在公告里给出 CNB 的下载地址：退出程序，解压覆盖即可，`%APPDATA%\DeskGlaze` 里的配置不用动。

## 日常

| 要做的事 | 怎么做 |
| --- | --- |
| 发版 | 和以前一样打标签。最后一步没成时手动运行 `distribute`：发布或补传，传过的会跳过。标签里的说明会放进清单，在程序的「设置 → 系统 → 更新」里显示；标题带「下载」的一节不显示，0.2.4 及更早的版本只显示「新功能」的前 5 条 |
| 续签 | 每周自动检查，剩 45 天以内才签。也可以手动运行「只续签」 |
| 撤下有问题的版本 | 写进 `tools/release/revoked.json`，如 `["0.2.4"]`，合并后用上一个好的标签运行「发布或补传」。**旧版（0.2.3 及更早）不看这个**，还要把 GitHub 的「最新发布」改回好的版本，再尽快发修复版 |
| 换密钥 | `release.conf` 里加一行新公钥，发版；等大家升级后再换 Secret，最后删掉旧的那行 |
| 私钥泄露 | 停用 `distribute`，发布只信任新公钥的版本。旧公钥不能再留 |
| 更新签名工具 | 在插件仓库改 `tools/lib`，再运行 `node tools/release/sync.mjs 插件仓库的路径` |

同一个版本不能换包。要改就发下一个版本号。

## 用户那边

文件都在 `%APPDATA%\DeskGlaze`，旧的一个也不会动：

| 位置 | 内容 |
| --- | --- |
| `update-meta`、`store-meta` | 清单、见过的最大序号、第一次启用前的 `config-*.ini` 备份 |
| `store-meta\installed` | 从商店装的每个插件的收据 |
| `store-images-v2` | 新商店的图片；旧的 `store-cache` 原样留着 |
| `plugins-old` | 更新、卸载时换下来的插件 |

- **退回旧版程序**：直接用旧的 exe 覆盖，配置和插件照常
- **换回更新前的插件**：`deskglaze.exe --restore-plugin 插件名`，不用联网。会先列出要变的文件，确认后才动，现在的文件也会留在 `plugins-old`。退回旧版程序后也可以用新版 exe 运行这一条
- 换插件时断电，下次启动会自动接着完成或放回原来的
