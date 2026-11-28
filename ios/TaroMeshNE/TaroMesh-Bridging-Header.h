#ifndef TAROMESH_BRIDGING_HEADER_H
#define TAROMESH_BRIDGING_HEADER_H
#include <stdint.h>
// Rust staticlib（crates/client，target aarch64-apple-ios）导出的入口。
int32_t taromesh_ios_start(int32_t fd, uint16_t mtu, const char *config_path);
void taromesh_ios_set_language(const char *tag);
void taromesh_ios_stop(void);
#endif
