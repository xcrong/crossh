# 开启远程后配对地址指向 Clash TUN

## 症状

`crossh daemon remote on` / 设置里的远端配对串显示 `198.18.0.1` 而不是 Wi-Fi 的局域网地址（如 `192.168.0.106`），远端按配对串连接失败；`ifconfig` 可见 `Meta`（TUN，`POINTOPOINT`，`198.18.0.0/15`）和正常物理网卡（如 `wlp2s0`）。

## 根因

`crossh-session::remote::detect_lan_host` 之前用 UDP `connect("8.8.8.8:80")` 再读 `local_addr()` 的方式推断本机地址。开启 Clash TUN 后默认路由被 TUN 接管，探测结果就是 TUN 的 `198.18.0.1`。daemon 实际监听 `0.0.0.0:port` 没问题，错的只是写进配对串的主机地址。

## 规则

- 局域网地址必须从网卡枚举（unix 用 `getifaddrs`）获取，跳过 `IFF_LOOPBACK` 与 `IFF_POINTOPOINT`（TUN/PPP）。
- 排序优先 RFC1918 私网地址，并降低 `docker`/`veth`/`br-`/`vmnet`/`tun`/`utun`/`wg` 等虚拟网卡权重；默认路由探测仅作无枚举能力平台的兜底。
- 设置页把所有候选地址放进下拉选择框，选择结果保存在 `daemon/remote/host.txt`；换网络后旧地址不在扫描结果中时自动回退排序第一项。CLI 默认主机地址也读取同一选择。

## 验证方法

`cargo test -p crossh-session --lib remote::tests`（含 `lan_host_skips_tun_and_virtual_bridges`）；本机开启 Clash 后执行 `crossh daemon remote pair` 应输出物理网卡的 `192.168.x.x`。

## 搜索关键词

`detect_lan_host`, `pairing`, `198.18`, `Clash`, `TUN`, `Meta`, `getifaddrs`, `IFF_POINTOPOINT`, `局域网地址`, `配对串`
