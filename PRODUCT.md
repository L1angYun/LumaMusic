# Luma Music

<!-- impeccable:product-schema 1 -->

## Platform

adaptive

## Stack

Windows 桌面原生应用（仅发行 Windows 版本，不发行 iOS、Android 或 Web 版）。Rust、egui、miuix-rs、MiSans。可执行文件不依赖安卓模拟器或常连手机。

`impeccable` 的 Platform 字段只接受 `web`、`ios`、`android`、`adaptive`，没有 Windows 桌面这个取值。这里填 `adaptive` 是为了让工具走原生应用分支、关闭只适用于 Web 的浏览器检查；iOS、Android 平台规范不适用于本项目，视觉规范以 `DESIGN.md` 为准。

## Users

平时在电脑上听 QQ 音乐、在意听歌统计和同步歌词，也希望使用其他曲库的听众。

## Product Purpose

启动后直接进入曲库。用侧栏、搜索和歌曲列表找歌，播放时可点封面进入沉浸页。QQ 音乐在同一窗口完成找歌、登录、选音质、切歌和看歌词。推荐与歌单放在前面，个人查询按需打开。

## Brand Commitments

桌面参考 Voxelight 的材质和层次，沉浸播放以 iPad 横屏音乐播放界面为参照。MiSans 为主字体。

## Capabilities and Constraints

QQ 音乐为主要平台。第三方客户端需区分登录结果、曲库收录的版本和当前解码格式。实测范围随版本公开。支持用户自有音乐和其他可接入的服务。
