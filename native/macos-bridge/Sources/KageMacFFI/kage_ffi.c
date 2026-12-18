#include "kage_ffi.h"

uint32_t kage_ffi_abi_version(void) { return KAGE_FFI_ABI_VERSION; }

// Contadores atômicos (relaxed) usados entre o thread RT e a fila de controle: sem locks.
void kage_ffi_counter_add(uint64_t* counter, uint64_t value) {
    __atomic_fetch_add(counter, value, __ATOMIC_RELAXED);
}

uint64_t kage_ffi_counter_load(const uint64_t* counter) {
    return __atomic_load_n(counter, __ATOMIC_RELAXED);
}
