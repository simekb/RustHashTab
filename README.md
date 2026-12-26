# RustHashTab

用 Rust 重写的 [OpenHashTab](https://github.com/namazso/OpenHashTab) 自用版：在文件属性里计算和核对哈希。
只支持 Windows 10 x64 及以上，界面为简体中文。

> 目前是 beta：已在真实的 Windows 上安装并正常运行，但测试过的机器还很少。

## 安装

1. 从 [Releases](https://github.com/simekb/RustHashTab/releases) 下载 `RustHashTab-*-x64.zip`，解压到任意文件夹（`rusthashtab.exe` 和 `rusthashtab_shell.dll` 要放在一起）。
2. 双击 `rusthashtab.exe`，选“安装到资源管理器”。不需要管理员权限，装好后解压的文件夹可以删掉。

程序没有代码签名，SmartScreen 可能拦截：点“更多信息 → 仍要运行”，或在解压前右键 zip → 属性 → 勾选“解除锁定”。

更新：运行新版的 exe，选“重新安装 / 更新”，然后重启资源管理器（或注销）换上新 DLL。
卸载：在 Windows 的“应用”设置里，或再次运行 exe 选“卸载”。

## 使用

- **右键 → 属性 → “哈希”标签**，支持多选和文件夹。点开标签才开始计算。
- **右键 → 计算哈希**，打开独立窗口。Win11 在“显示更多选项”里（或按住 Shift 右键）。
- **打开 `.sha256`、`.md5`、`.sfv` 等校验文件**，会自动核对其中列出的文件：绿色匹配，橙色匹配但算法不防篡改，红色不匹配。
- **先复制官网上的哈希，再打开标签**，会自动核对；也可以粘贴到“核对”框。
- 双击哈希复制它，双击文件名或算法复制整行；`Ctrl+C` 复制所选；点列标题排序。
- 独立窗口跟随系统的深色模式（Win10 1903 及以上），可在设置里关掉，重新打开窗口后生效。属性页始终是浅色，与 Windows 的“属性”窗口一致。
- “保存…”导出校验文件；按住 `Shift` 点击则直接存到文件旁边。

## 与 OpenHashTab 的差别

- 不接 VirusTotal API，改为右键菜单里用浏览器打开该哈希的页面（不上传文件）。
- 没有更新检查、多语言、NTFS 命名流、摘要窗口（统计直接显示在列表下方）。
- 右键菜单打开独立进程，计算崩溃也不影响资源管理器。
- 校验文件里指向其他机器的网络路径会被拒绝，避免 Windows 自动向陌生服务器发送登录凭据。
- 校验文件里看不懂的行、不支持的算法会明确提示，不会只显示“匹配”。
- 属性页最多处理 10 万个文件，更多时请用右键菜单的“计算哈希”；这样资源管理器的内存用量有上限。
- 导出的 corz 注释写入文件的真实修改时间，原版固定写 1970 年。
- 使用自己的 COM 标识和注册表项，可以与 OpenHashTab 同时安装。

## 代码结构

| 目录 | 内容 |
| --- | --- |
| `core/` | 与平台无关：`algos` 51 种算法，`sumfile` 解析校验文件，`job` 收集文件、并行计算、核对，`export` 导出 |
| `app/` | Windows 界面与 exe：`pane` 主界面，`settings` 设置，`theme` 深色模式，`install` 安装与卸载 |
| `shell/` | 资源管理器扩展 DLL：把 `app::pane` 放进属性页，右键菜单只负责启动 exe |

数据流只有一条：界面调用 `job::run()`（后台线程）→ 得到 `Report` → 显示或导出。界面用定时器读取进度，不跨线程发消息。

扩展运行在 explorer.exe 里，修改 `shell/` 或 `pane` 时要守住两条：所有系统回调都要用 `guard` 拦住 panic；DLL 加载后不卸载。
`catch_unwind` 拦不住内存耗尽，所以属性页里的数据量也必须有上限（`Options::max_files`）。

## 构建

Windows 上安装 Rust 与 Visual Studio 生成工具后：

    cargo build --release -p rusthashtab -p rusthashtab_shell

Linux 上交叉编译（需要 mingw-w64；发布的 zip 就是这样构建的）：

    rustup target add x86_64-pc-windows-gnu
    cargo build --release -p rusthashtab -p rusthashtab_shell --target x86_64-pc-windows-gnu

发布：改 `Cargo.toml` 与 `app/res/version.rc` 的版本号并推送，然后在 GitHub 的 Actions → 发布 → Run workflow 点一次。

测试核心逻辑（任何系统）：`cargo test`。
不想反复重启资源管理器时，安装后用 `cargo run -p rusthashtab_shell --example host -- 文件路径` 单独显示属性页，加 `--loop` 可反复开关检查泄漏。
解析器的模糊测试可以加长：`FUZZ_ROUNDS=3000 cargo test --release never_panic`。依赖漏洞用 `cargo audit` 检查。

## 许可证

GPL-3.0-or-later，见 `COPYING`。算法移植、校验文件语法、测试数据和图标来自 OpenHashTab（© namazso 及贡献者）。
