#ifndef RDC_MOBILE_STATUS_H
#define RDC_MOBILE_STATUS_H
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif

/* In-process presentation only. The trusted host supplies the current access
 * decision and both timestamps from one monotonic clock at presentation time.
 * Bind app-presence originals to the exact app in the host's operation ledger.
 * Zero-initialize all fields. No pointer, ownership transfer or audio output. */
typedef struct {
    uint8_t principal[32], target[32], original[16], kind;
} RdcStatusBinding;
enum { RDC_APP_PRESENCE=1, RDC_DEVICE_REACHABLE=2 };
enum { RDC_ALLOWED=1, RDC_DENIED=2, RDC_CONFIRM=3, RDC_AMBIGUOUS=4, RDC_UNSUPPORTED=5 };
enum { RDC_ABSENT=0, RDC_PENDING=1, RDC_UNKNOWN=2, RDC_FAILED=3,
       RDC_VERIFIED_FALSE=4, RDC_VERIFIED_TRUE=5 };
typedef struct {
    uint64_t now_ms, deadline_ms;
    RdcStatusBinding request, observed;
    uint8_t access, state, cancelled, reserved[3];
} RdcStatusInput;

enum { RDC_REPLY_INVALID=0, RDC_REPLY_CANCELLED=1, RDC_REPLY_CHOOSE=2,
       RDC_REPLY_DENIED=3, RDC_REPLY_CONFIRM=4, RDC_REPLY_UNSUPPORTED=5,
       RDC_REPLY_EXPIRED=6, RDC_REPLY_UNVERIFIED=7, RDC_REPLY_PENDING=8,
       RDC_REPLY_FAILED=9, RDC_REPLY_INSTALLED=10, RDC_REPLY_NOT_INSTALLED=11,
       RDC_REPLY_REACHABLE=12, RDC_REPLY_UNREACHABLE=13, RDC_REPLY_GATEWAY=14 };
/* Use exactly length UTF-8 bytes. Zero length means remain silent. */
typedef struct { uint8_t code, length, text[96]; } RdcStatusReply;
/* Present a successful, validated gateway snapshot. Online describes a relay.
 * It does not establish worker readiness or authorize any operation.
 * Returns RDC_REPLY_GATEWAY and ASCII text, or a silent invalid reply. */
RdcStatusReply rdc_gateway_summary_v1(uint8_t online, int64_t pending);
RdcStatusReply rdc_mobile_status_v1(RdcStatusInput input);
#ifdef __cplusplus
}
#endif
#endif
