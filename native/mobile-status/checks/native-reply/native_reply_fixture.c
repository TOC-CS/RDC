#include <jni.h>

/* Test-only library. It returns the controlled reply supplied by the JVM caller. */
JNIEXPORT jbyteArray JNICALL Java_org_tocministries_rdc_MobileStatus_project(
    JNIEnv *env, jclass cls, jlong now, jlong deadline, jbyteArray request,
    jbyteArray observed, jint access, jint state, jboolean cancelled) {
    (void)env;
    (void)cls;
    (void)now;
    (void)deadline;
    (void)observed;
    (void)access;
    (void)state;
    (void)cancelled;
    return request;
}
