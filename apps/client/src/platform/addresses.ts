import { networkInterfaces } from "node:os";

/** 非本地访问开启后其他设备可尝试的 IPv4 地址；沿用当前监听的协议与端口。 */
export function remoteAddresses(localAddress: string): string[] {
  const url = new URL(localAddress);
  const addresses = Object.values(networkInterfaces())
    .flat()
    .filter((item) => item && item.family === "IPv4" && !item.internal && !unreachable(item.address))
    .map((item) => `${url.protocol}//${item!.address}:${url.port || (url.protocol === "https:" ? "443" : "80")}`);
  return [...new Set(addresses)];
}

/** 自动分配的链路本地地址与代理软件常用的虚拟网段，其他设备通常无法访问。 */
function unreachable(address: string): boolean {
  const [first, second] = address.split(".").map(Number);
  return (first === 169 && second === 254) || (first === 198 && (second === 18 || second === 19));
}
