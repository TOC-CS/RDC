#include "rdc_mobile_status.h"
#include <jni.h>
#include <stddef.h>

_Static_assert(sizeof(RdcStatusBinding) == 81, "binding layout");
_Static_assert(sizeof(RdcStatusInput) == 184, "input layout");
_Static_assert(offsetof(RdcStatusInput, access) == 178, "tag offset");
_Static_assert(sizeof(RdcStatusReply) == 98, "reply layout");

static int binding(JNIEnv *env, jbyteArray src, RdcStatusBinding *dst) {
    if (!src || (*env)->GetArrayLength(env, src) != 81) return 0;
    (*env)->GetByteArrayRegion(env, src, 0, 81, (jbyte *)dst);
    return !(*env)->ExceptionCheck(env);
}

JNIEXPORT jbyteArray JNICALL
Java_org_tocministries_rdc_MobileStatus_project(
    JNIEnv *env, jclass cls, jlong now, jlong deadline, jbyteArray request,
    jbyteArray observed, jint access, jint state, jboolean cancelled) {
    (void)cls;
    RdcStatusInput in = {0};
    if (cancelled) {
        in.cancelled = 1;
    } else {
        if (access < 1 || access > 5) return NULL;
        in.access = (uint8_t)access;
        if (access == RDC_ALLOWED) {
            if (now < 0 || deadline < 0 || state < 0 || state > 5) return NULL;
            in.now_ms = (uint64_t)now;
            in.deadline_ms = (uint64_t)deadline;
            in.state = (uint8_t)state;
            if (!binding(env, request, &in.request)) return NULL;
            if (state && !binding(env, observed, &in.observed)) return NULL;
        }
    }
    RdcStatusReply reply = rdc_mobile_status_v1(in);
    if (reply.length > sizeof(reply.text)) return NULL;
    jbyteArray result = (*env)->NewByteArray(env, 1 + reply.length);
    if (!result) return NULL;
    jbyte data[97] = { (jbyte)reply.code };
    for (unsigned i = 0; i < reply.length; ++i) data[i+1] = (jbyte)reply.text[i];
    (*env)->SetByteArrayRegion(env, result, 0, 1 + reply.length, data);
    return (*env)->ExceptionCheck(env) ? NULL : result;
}

JNIEXPORT jstring JNICALL
Java_org_tocministries_rdc_MobileStatus_gatewaySummary(
    JNIEnv *env, jclass cls, jboolean online, jlong pending) {
    (void)cls;
    RdcStatusReply r = rdc_gateway_summary_v1(online, pending);
    if (r.code != RDC_REPLY_GATEWAY || !r.length || r.length > sizeof(r.text)) return NULL;
    jchar text[96];
    for (unsigned i = 0; i < r.length; ++i) {
        if (r.text[i] < 32 || r.text[i] > 126) return NULL;
        text[i] = r.text[i];
    }
    return (*env)->NewString(env, text, r.length);
}
