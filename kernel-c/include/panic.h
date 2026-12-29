/* 致命错误：打印原因后停机。
 * 这一阶段没有可恢复的异常处理，panic 就是终点；
 * 后续接上 IDT 后，异常向量也会走到这里。
 */
#ifndef MHK_PANIC_H
#define MHK_PANIC_H

void kpanic(const char *fmt, ...) __attribute__((noreturn));

#define KASSERT(cond, msg)                              \
    do {                                                \
        if (!(cond)) {                                  \
            kpanic("assert failed: %s (%s:%d)", (msg),  \
                   __FILE__, __LINE__);                 \
        }                                               \
    } while (0)

#endif
