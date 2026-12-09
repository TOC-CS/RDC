#ifndef RDC_CAPTURED_CAPABILITY_PREFLIGHT_INC
#define RDC_CAPTURED_CAPABILITY_PREFLIGHT_INC

#import <Foundation/Foundation.h>
#import <objc/runtime.h>
#import <string.h>

@protocol RDCCapturedCapabilitySessionQuery <NSObject>
+ (id)sharedSession;
- (id)remoteInterfaceCapabilities;
@end
@protocol RDCCapturedCapabilityVersionQuery <NSObject>
- (unsigned long long)versionForCapability:(NSString *)capability;
@end

static NSDictionary *RDCCapturedCapabilityResult(BOOL available, NSNumber *version, NSString *reason)
{
  return @{@"available":@(available), @"required_version":@2,
           @"advertised_version":version ? (id)version : (id)NSNull.null, @"reason":reason};
}

/* Confirm the observed 64-bit Objective-C ABI before any corresponding query.
 * Metadata only: no dynamic forwarding, invocation, capability writes, or input. */
static BOOL RDCCapturedCapabilityABI(Class cls, BOOL classMethod, SEL selector,
                                    const char *resultType, NSUInteger arguments)
{
  if (!cls || !selector || (arguments != 2 && arguments != 3)) return NO;
  Method method=classMethod ? class_getClassMethod(cls,selector) : class_getInstanceMethod(cls,selector);
  if (!method) return NO;
  const char *encoding=method_getTypeEncoding(method);
  if (!encoding) return NO;
  const char *expected=(arguments==2 && !strcmp(resultType,"@")) ? "@16@0:8" :
    ((arguments==3 && !strcmp(resultType,"Q")) ? "Q24@0:8@16" : NULL);
  if (!expected || strcmp(encoding,expected)) return NO;
  NSMethodSignature *signature=[NSMethodSignature signatureWithObjCTypes:encoding];
  if (!signature || signature.numberOfArguments != arguments ||
      strcmp(signature.methodReturnType,resultType) ||
      strcmp([signature getArgumentTypeAtIndex:0],"@") ||
      strcmp([signature getArgumentTypeAtIndex:1],":")) return NO;
  NSUInteger returnLength=resultType[0]=='@' ? sizeof(id) : sizeof(unsigned long long);
  return signature.methodReturnLength==returnLength &&
    (arguments==2 || !strcmp([signature getArgumentTypeAtIndex:2],"@"));
}

/* Literal-source host-test seam only. Never accept a Class or selector from a WDA request. */
static NSDictionary *RDCCapturedCapabilityPreflightForClass(Class runnerClass)
{
  @try {
    if (!runnerClass)
      return RDCCapturedCapabilityResult(NO,nil,@"runtime_class_missing");
    if (!RDCCapturedCapabilityABI(runnerClass,YES,@selector(sharedSession),"@",2))
      return RDCCapturedCapabilityResult(NO,nil,@"shared_session_abi_mismatch");
    if (!RDCCapturedCapabilityABI(runnerClass,NO,@selector(remoteInterfaceCapabilities),"@",2))
      return RDCCapturedCapabilityResult(NO,nil,@"capabilities_getter_abi_mismatch");

    id session=[(Class<RDCCapturedCapabilitySessionQuery>)runnerClass sharedSession];
    if (!session)
      return RDCCapturedCapabilityResult(NO,nil,@"session_missing");
    if (!RDCCapturedCapabilityABI(object_getClass(session),NO,
                                 @selector(remoteInterfaceCapabilities),"@",2))
      return RDCCapturedCapabilityResult(NO,nil,@"capabilities_getter_abi_mismatch");

    id capabilities=[(id<RDCCapturedCapabilitySessionQuery>)session remoteInterfaceCapabilities];
    if (!capabilities)
      return RDCCapturedCapabilityResult(NO,nil,@"capabilities_missing");
    if (!RDCCapturedCapabilityABI(object_getClass(capabilities),NO,
                                 @selector(versionForCapability:),"Q",3))
      return RDCCapturedCapabilityResult(NO,nil,@"version_abi_mismatch");

    unsigned long long version=[(id<RDCCapturedCapabilityVersionQuery>)capabilities
                                 versionForCapability:@"HID event recording"];
    return RDCCapturedCapabilityResult(version>=2,@(version),
                                        version>=2 ? @"available" : @"version_below_required");
  } @catch (NSException *exception) {
    (void)exception;
    return RDCCapturedCapabilityResult(NO,nil,@"preflight_exception");
  }
}

/* Runtime entry: query the existing authorized runner session only.
 * Call before snapshot/record construction. A later legitimate version >=2
 * still requires the existing exact-app, foreground, and frame admission.
 * This helper cannot construct or dispatch events and does not modify capability state. */
NSDictionary *RDCCapturedCapabilityPreflight(void)
{
  @try {
    return RDCCapturedCapabilityPreflightForClass(NSClassFromString(@"XCTRunnerDaemonSession"));
  } @catch (NSException *exception) {
    (void)exception;
    return RDCCapturedCapabilityResult(NO,nil,@"preflight_exception");
  }
}

#endif
