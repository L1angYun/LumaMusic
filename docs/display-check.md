# Windows 前台整窗闪烁复测

Windows 新用户默认开启「稳定刷新」。已保存的开关状态会保留。非沉浸页面在前台获得焦点时，即使暂停也跟随垂直同步刷新。失焦、最小化或开启「减少动态效果」时暂停这项策略。[0.2.0 验证记录](https://github.com/L1angYun/LumaMusic/blob/v0.2.0/docs/verification.md)中的三组曲库样本都没有焦点，[0.4.0](verification-04.md) 和 [0.5.0](verification-05.md) 的前台测试只统计有效样本。

## 不切换当前窗口的快速检查

用 `LumaMusic.exe --snapshot .\library.png --sample-updates --frames 180 --compact` 在后台采集曲库首页。另加 `--gl` 可用 OpenGL 复测。未指定 `--local` 时使用空曲库。程序不请求焦点，按连续渲染更新采样。查看报告中的 `consecutive=true`、`valid=true`、`requested=180`、`received=180` 和 `skipped_updates=0`。漏帧、调整尺寸或回读积压会中止本次测试。该模式仍显示 `sample_window=false`，无法据此判断前台刷新和显示器最终输出。

## 先复现，再采样

使用同一台显示器，固定窗口大小、亮度和刷新率。先在普通窗口里对比暂停、播放、滚动和最小化还原，记下整窗明暗变化出现的时机。再单独切换「设置」里的「稳定刷新」作对照。若另测可变刷新率（VRR），每轮只改一项，测完恢复原设置。

将 `LumaMusic.exe` 单独复制到一个可写的空目录，放入一段时长足够覆盖整轮测试的 WAV 音频，命名为 `sample.wav`。在该目录打开 PowerShell，**逐条执行，每次等窗口自动关闭**。这些诊断静音，不保存曲库状态。`--sample-window` 会置顶并请求焦点，采样期间不要切换窗口、调整大小或手动滚动。

```powershell
$out = (New-Item -ItemType Directory -Path ".\display-$(Get-Date -Format yyyyMMdd-HHmmss)").FullName
$sample = @('--sample-window', '--observe', '10', '--frames', '120')
.\LumaMusic.exe --snapshot "$out\idle.png"    @sample --audio .\sample.wav
.\LumaMusic.exe --snapshot "$out\play.png"    @sample --audio .\sample.wav --playing
.\LumaMusic.exe --snapshot "$out\off.png"     @sample --audio .\sample.wav --playing --no-steady
.\LumaMusic.exe --snapshot "$out\gl.png"      @sample --audio .\sample.wav --playing --gl
.\LumaMusic.exe --snapshot "$out\restore.png" @sample --audio .\sample.wav --playing --sample-restore
```

用 `play` 分别对比 `idle`、`off` 和 `gl`。默认使用 Direct3D 12，`--gl` 切到 OpenGL。`--steady` 可在本次启动开启稳定刷新，`--no-steady` 仅在 `--snapshot` 诊断中关闭它。`--sample-restore` 自动最小化并还原测试窗口，确认重新获得焦点后才预热，**还原瞬间需另行目测**。

### 单独测曲库滚动

`--sample-scroll` 会直接读取程序旁的 `LumaData`，即使没加 `--local` 也会读取。只在上述测试副本中操作。先正常打开副本，导入足够多的测试曲目，让列表能滚动，关闭「减少动态效果」后退出。回到同一 PowerShell 窗口执行以下命令。滚动和还原都需要 `--sample-window`。

```powershell
.\LumaMusic.exe --snapshot "$out\scroll.png" @sample --sample-scroll --steady
```

### 从首页进入沉浸播放再返回

在同一测试副本中把窗口保持在曲库首页，不要开启减少动态效果。下面两条命令分别从顶部唱片和底栏封面进出播放器。另加 `--gl` 可检查 OpenGL，请换用新的输出文件名。

```powershell
.\LumaMusic.exe --snapshot "$out\album.png" --sample-window --sample-player --compact --playing --audio .\sample.wav --frames 600
.\LumaMusic.exe --snapshot "$out\dock.png" --sample-window --sample-player --from-dock --compact --playing --audio .\sample.wav --frames 600
```

仅当 `before`、`enter_frames`、`shown`、`exit_frames`、`returned` 均大于零时，才确认从选定封面出发，实际显示过沉浸页并完整返回。缺少封面所在的首页横幅、帧数不足、禁用动画或渲染回退，均可能收到 `player_transition_not_observed`。这些测试直接驱动进入与返回状态，没有模拟鼠标点击。

### 连续切换沉浸场景

在单独的测试目录运行以下两组。加上 `--mode 0` 进入沉浸播放，场景编号从 0 开始，和场景面板上的数字键顺序相差一位。请勿同时使用滚动或还原参数。

```powershell
.\LumaMusic.exe --snapshot "$out\scenes-dx.png" --sample-window --sample-scenes --compact --mode 0 --audio .\sample.wav --frames 1200
.\LumaMusic.exe --snapshot "$out\scenes-gl.png" --sample-window --sample-scenes --compact --mode 0 --audio .\sample.wav --frames 1200 --gl
```

确认 `sample_scenes=true ready=true visited=10`。只有单独显示过的场景才计入 `visited`。未启用「减少动态效果」时，还应看到 `blended_frames` 大于零。程序在全部场景准备好后采样。高刷新率下如果采样过短，可能收到 `scenes_not_observed`，可将帧数提高到 1800，另存结果。超时、失焦和渲染降级都不能当作通过。

## 怎么读结果

先看同名 TXT。**每份 `valid=false` 都是失败样本，即使 `flashes=0` 也不能算通过。** 保留失败记录，按 `reason` 排查并换新输出目录复测。例如 `focus_lost` 表示失焦，`scroll_no_overflow` 表示列表太短，`restore_timeout` 表示未及时确认还原。缺少报告或 `sample_window=false` 也不能作为前台验证依据。

对 `valid=true reason=ok sample_window=true` 的报告，先核对 `renderer`、`active`、`steady` 和 `reduced` 是否符合场景。有效只说明采样完成，还要分别看两个阶段。

- **自然观察**先预热 1 秒，再按示例观察 10 秒。应有 `focused=raw_updates`、`minimized=0`。稳定刷新生效时 `paced=raw_updates`，关闭时 `paced=0`。`updates` 的 `p50`、`p95` 和 `max` 描述应用更新间隔。
- **连续截图**按示例请求 120 帧，只保存最后一帧 PNG。核对 `target`、`requested`、`received`、`foreground_samples` 相等，且 `skipped_updates=0`。滚动发生在此阶段，用 `scroll_frames` 和 `scroll_span_pt` 确认实际位移。还原组另查 `minimize_observed=true` 和 `restore_observed=true`。

查看 `flashes`、`brightness_pulses` 和 `blank_frames`，分别检查疑似闪动、短暂明暗波动和空白帧。即使均为零，也无法排除窗口合成、显卡输出或面板亮度变化。反馈时附上成功与失败的 TXT、版本、显卡驱动、显示器型号、刷新率、VRR 状态和肉眼看到的现象。分享前遮掉私人曲名和路径。
