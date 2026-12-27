/* 真机（Redmi Note 5A / ugglite）链接入口：先钉死基址，再引入公共布局。
 *
 * 基址必须等于 Android boot image 头里的 kernel_addr（这台机器是 0x80008000），
 * LK 会把 Image 原样装到该地址并从首字节进入，我们不做任何重定位。
 * 公共布局在 link.ld，其中的 PROVIDE 默认值会被这里的赋值覆盖。
 */
__image_base = 0x80008000;
/* text_offset 与 kernel_addr 对齐：RAM 基址 0x80000000 + 0x8000 = 0x80008000，
 * 这样即使某个 LK 按 Image 头重定位，装载地址也不会和链接地址打架 */
__text_offset = 0x8000;

INCLUDE link.ld
