#pragma once
#include <stdint.h>
#include <stddef.h>
// One or two concatenated tracks, each 4..64 events. Caller retains the
// readable buffer throughout the call. Pass second_count=0 for one track.
// Down=1, up=2, move=0x10000+ms, pause=0x20000+ms.
// Returns zero on invalid input. Otherwise high 32 bits are first release ms,
// low 32 bits are second release ms (zero if absent). Scheduled time only.
uint64_t rdc_mobile_releases_v1(const uint32_t *events, size_t first_count, size_t second_count);
