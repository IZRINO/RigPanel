# 插件源仓库与离线快照

使用经审查的源码提交、固定版本的 Windows `rigpanel-cli`、Git 和 Python 3.11+。构建和本地校验离线处理源码、夹具和制品，发布工具使用 HTTPS GET 读回已部署制品。[里程碑 4A 协议](milestone4-plugin-registry-and-decoupling.md#4a-插件源与分发) · [4B 正式切换发布](#4b-正式切换发布)

## 构建和核对

在独立源仓库的 Git 提交中写入 `source.toml`，并按插件保存明文文件：

```toml
[[plugin]]
path = "plugins/example"
min_rigpanel_version = "0.1.0"
```

每个目录提供 `manifest.toml`、`plugin.luau`、`fixture.json`。允许打包 `assets/` 和 `presets/`；夹具、许可和证据说明保留在源码仓库，不自动进入 ZIP。`min_rigpanel_version` 由发布方维护。仅当具有公开的型号、固件和验证范围证据时，才在条目增加 HTTPS `evidence_url`；否则发布工具只标记为离线检查通过。

```powershell
python $tool build --cli $cli --repo $sourceRepo --commit $commitSha `
    --index-url https://plugins.example.test/index.json --out $newTree
python $tool verify-tree $newTree --cli $cli --index-url https://plugins.example.test/index.json
```

`$tool` 指向 `scripts/plugin-source.py`。`$commitSha` 是完整 40 位小写 SHA；工具直接读取 Git blob，不打包工作区改动或链接。ZIP 文件顺序、时间和属性固定。工具在最终不可变路径上的 `.rgp` 原字节上逐包运行 `plugin check` 与 `plugin test --fixture`；任一失败，不生成目标目录。`--out` 必须是不存在的新目录。

每次发布以 `--history <旧源树>` 读入已经部署并复核的完整历史；可重复指定。工具保留相同版本的原索引行、原路径和原字节，拒绝复用同版本发布不同制品或不同声明。仍在 `source.toml` 中的历史制品会用本次提交的夹具重新执行两条离线命令。发布目录有 512 条上限；用 `--retire <插件ID>@<版本>`（可重复）将旧条目移出本次目录，但仍传入完整历史。这不会删除原文件，也不会允许复用原地址或版本号。

`verify-tree` 只接受本工具生成的完整相对制品树，检查签名（如指定）和每条制品的摘要、长度及静态元数据。镜像原样同步索引与制品，不重排 JSON。

## 官方签名

独立源仓库的 CI 按以下阶段配置，普通 PR 不获得上传或签名权限：

1. PR 只运行 `build` 和 `verify-tree`。受保护的发布任务从已合入的确切提交重新运行这两条命令，带上全部历史源树，产出未签名候选。
2. 只上传候选的 `artifacts/` 到实际服务玩家的不可变地址；不要先覆盖线上 `index.json`，不要删除旧制品。
3. 受保护的签名任务从可审核的存档取得所有历史正式索引，再执行：

   ```powershell
   python $tool sign-published $newTree --cli $cli --official --index-url $originIndexUrl `
       --history $archivedIndex --sequence $nextSequence --key-id $keyId `
       --signing-key $temporaryPrivateKey --out $signedIndex
   ```

   `--history` 可重复，须传入全部历史；只有首发用 `--initial-release`。工具按宿主规则验历史索引签名，拒绝旧序号、同序号异内容和复用已发布版本。用正式直连 HTTPS 的 `/.../index.json` 地址；工具向同目录所有相对制品发 `GET`，校验证书和主机名，不跟跳转、不透传索引查询，按大小上限核对原始字节。全部通过后才读取私钥签名并原子生成新的索引文件。
4. 最后部署签名索引到正式 `index.json` 的位置，按原字节存档，镜像不得重写。上传步骤由独立源仓库管理员配置，工具不会执行。

签名任务只传本地临时 Ed25519 PKCS#8 DER 私钥的路径；不要把密钥字节放进 Git、命令参数、日志或制品。低层 `plugin source sign` 和 `build --sequence ... --official` 可以离线签内部快照或测试夹具，但不会核查线上制品，不能替代正式门禁。

官方公钥在宿主构建时以 `RIGPANEL_OFFICIAL_INDEX_KEYS` 提供，值为 JSON 数组，例如 `[{"key_id":"<id>","public_key":"<64 位小写十六进制>"}]`；正式发布工作流读取同名仓库变量。轮换时先用新旧公钥构建并发布宿主，再切换签名。`--verify-key <id> <公钥十六进制>` 仅供离线制品工具测试显式公钥，不改变已分发宿主的信任。没有配置正式公钥时，官方直连和镜像缺少可用信任根，拒绝索引；本仓库不会内置公开测试种子对应的公钥作为正式信任，也不附带任何未批准的厂商制品。

## 安装器选入

准备一个仅含已签 `index.json` 与选定制品的目录，不重新签名或编辑索引。相对引用使用索引中的同一 `artifacts/<源码提交 SHA>/<raw_sha256>/<包名>` 路径；绝对引用的本地路径为 `artifacts/by-sha256/<raw_sha256>/<plugin_id><格式后缀>`。未随附条目可留在索引中，离线目录不展示它们。

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\build-installer.ps1 `
    -PluginSnapshotPath $verifiedSnapshot
```

构建使用同一份宿主公钥验签，并比对所有随附包长度、原始 SHA-256、内容指纹和静态声明。只复制通过校验的文件，复验暂存副本后编入安装器。省略 `-PluginSnapshotPath` 则不嵌入快照。安装后的只读 `plugin-snapshot/` 在应用目录内；导入预览、确认、授权是分别的操作，仍只在用户数据目录发布已选中的包。原位升级只替换安装目录的快照资源，不写入已有插件、授权或缓存。

正式发布工作流可读入经审查的公开 GitHub 制品仓库：配置 `RIGPANEL_OFFICIAL_SNAPSHOT_REPOSITORY`（`owner/repo`）和 `RIGPANEL_OFFICIAL_SNAPSHOT_COMMIT`（完整 40 位小写提交 SHA），宿主公钥须已配置。该提交的 `plugin-snapshot/` 只含选定的静态资源；用 `.gitattributes` 的 `plugin-snapshot/** -text` 保证检出的索引和制品不发生行尾转换。工作流不执行该仓库中的代码，也不向它发布文件，只复验并编入安装器。两项变量均未设置时，构建不带离线快照；配置不全或校验失败则停止构建。已安装的 `rigpanel-cli plugin source verify-snapshot` 不传路径时从可执行文件所在目录校验实际快照。

## 4B 正式切换发布

以下为 `0.2.0` 切换版的发布设计，待实现与验收。[4B 路线与矩阵](milestone4-plugin-registry-and-decoupling.md) · [切换验收入口](testing.md#4b-切换验收)

1. 固定待发布的 `0.2.0` 宿主构建和 `nicehck.pureaural` 包原字节，在受审目录项设定 `min_rigpanel_version = "0.2.0"`。记录源码提交、包原始 SHA-256 和完整内容指纹。按 4B 矩阵完成候选组合验收。正式发布工作流再使用验收所用版本的 Windows CLI 对拟发布的原字节复跑 `plugin check` 和 `plugin test --fixture`。包内示例预设使用合成数据。
2. 在受保护的独立源工作流中加入经审核的精确 `--retire example.pureaural-peq-direct@1.0.0`，切换及后续批次都传入该退役项与全部已签历史。当前工作流只传 `--history`，移除 `source.toml` 中的试点声明会保留活跃索引中的历史候选。先部署历史制品及新制品的不可变原字节，复核后签名发布新序号索引。同一索引加入 `nicehck.pureaural` 并移除试点候选。保存历史签名和制品原字节，玩家已装试点继续由本机插件管理处理。
3. 将线上复核过的已签索引和同一原字节包纳入固定提交的离线快照。切换版正式安装器必须具备正确的快照提交和官方公钥，并包含通过验签和双摘要校验的 `nicehck.pureaural` 条目。缺少条目、配置或校验失败时阻止发布。对实际安装文件运行 `plugin source verify-snapshot`，并在断网环境分别验收全新选装与旧版原位升级，再发布安装器。

同 ID 包回退从兼容的旧制品开始，由用户显式确认替换、重新授权及绑定。离线回退需要本机已有目标版本的制品。首个切换版本本身没有较早的同 ID 兼容外部包，离线快照可用于重新选装本次正式包。包回退的验收从 `0.2.0` 切换宿主开始。
