#import <Foundation/Foundation.h>
#import <CoreFoundation/CoreFoundation.h>
#import <stdio.h>
#import <stdlib.h>
#import "RDCCapturedCapability.inc"

/* Host mocks only. The literal helper above is tested without an XCTest
 * runtime, event constructor, input route, capability setter, or device. */
static id RDCMockSession;
static id RDCMockCapabilities;
static unsigned long long RDCMockVersion;
static NSUInteger RDCSharedCalls,RDCGetterCalls,RDCVersionCalls,RDCWrongCalls;
static NSUInteger RDCExceptionStage;
static NSString *RDCObservedKey;
static long RDCSelectedCase;
static NSUInteger RDCCaseOrdinal;

static void RDCMaybeThrow(NSUInteger stage)
{
  if (RDCExceptionStage==stage)
    @throw [NSException exceptionWithName:@"MockPrivateException"
        reason:@"Fixture details must never enter the reply" userInfo:@{@"private":@"fixture"}];
}

@interface RDCMockCapabilityObject : NSObject
- (unsigned long long)versionForCapability:(NSString *)capability;
@end
@implementation RDCMockCapabilityObject
- (unsigned long long)versionForCapability:(NSString *)capability
{
  RDCVersionCalls++;
  RDCMaybeThrow(3);
  RDCObservedKey=[capability copy];
  return RDCMockVersion;
}
@end

@interface RDCMockRunner : NSObject
+ (id)sharedSession;
- (id)remoteInterfaceCapabilities;
@end
@implementation RDCMockRunner
+ (id)sharedSession { RDCSharedCalls++; RDCMaybeThrow(1); return RDCMockSession; }
- (id)remoteInterfaceCapabilities { RDCGetterCalls++; RDCMaybeThrow(2); return RDCMockCapabilities; }
@end

@interface RDCWrongSharedRunner : NSObject
+ (unsigned long long)sharedSession;
- (id)remoteInterfaceCapabilities;
@end
@implementation RDCWrongSharedRunner
+ (unsigned long long)sharedSession { RDCWrongCalls++; return 2; }
- (id)remoteInterfaceCapabilities { RDCWrongCalls++; return nil; }
@end

@interface RDCWrongGetterRunner : NSObject
+ (id)sharedSession;
- (unsigned long long)remoteInterfaceCapabilities;
@end
@implementation RDCWrongGetterRunner
+ (id)sharedSession { RDCSharedCalls++; return RDCMockSession; }
- (unsigned long long)remoteInterfaceCapabilities { RDCWrongCalls++; return 2; }
@end

@interface RDCWrongVersionResult : NSObject
- (double)versionForCapability:(NSString *)capability;
@end
@implementation RDCWrongVersionResult
- (double)versionForCapability:(NSString *)capability { (void)capability; RDCWrongCalls++; return 2; }
@end

@interface RDCWrongVersionArgument : NSObject
- (unsigned long long)versionForCapability:(unsigned long long)capability;
@end
@implementation RDCWrongVersionArgument
- (unsigned long long)versionForCapability:(unsigned long long)capability { (void)capability; RDCWrongCalls++; return 2; }
@end

static void RDCReset(void)
{
  RDCSharedCalls=RDCGetterCalls=RDCVersionCalls=RDCWrongCalls=0;
  RDCExceptionStage=0;
  RDCObservedKey=nil;
  RDCMockVersion=2;
  RDCMockSession=[RDCMockRunner new];
  RDCMockCapabilities=[RDCMockCapabilityObject new];
}
static BOOL RDCReplyMatches(NSDictionary *reply, BOOL available, NSNumber *version, NSString *reason)
{
  NSSet *keys=[NSSet setWithArray:@[@"available",@"required_version",@"advertised_version",@"reason"]];
  id flag=reply[@"available"], required=reply[@"required_version"];
  id advertised=reply[@"advertised_version"];
  return [reply isKindOfClass:NSDictionary.class] &&
    [[NSSet setWithArray:reply.allKeys] isEqualToSet:keys] &&
    [flag isKindOfClass:NSNumber.class] &&
    CFGetTypeID((__bridge CFTypeRef)flag)==CFBooleanGetTypeID() && [flag boolValue]==available &&
    [required isKindOfClass:NSNumber.class] &&
    CFGetTypeID((__bridge CFTypeRef)required)!=CFBooleanGetTypeID() && [required integerValue]==2 &&
    (version ? ([advertised isKindOfClass:NSNumber.class] &&
                CFGetTypeID((__bridge CFTypeRef)advertised)!=CFBooleanGetTypeID() &&
                [advertised isEqualToNumber:version]) : advertised==NSNull.null) &&
    [reply[@"reason"] isEqualToString:reason];
}
static void RDCCheck(const char *name, BOOL (^body)(void), NSUInteger *checks)
{
  if (RDCCaseOrdinal++ != (NSUInteger)RDCSelectedCase) return;
  (*checks)++;
  BOOL passed=NO;
  @try { passed=body(); } @catch (NSException *exception) { (void)exception; }
  printf("CHECK %s %s\n",passed ? "PASS" : "FAIL",name);
  if (!passed) {
    printf("{\"checks\":%lu,\"passed\":%lu,\"failed\":1}\n",
           (unsigned long)*checks,(unsigned long)(*checks-1));
    exit(1);
  }
}

int main(int argc,const char *argv[])
{
  if (argc!=2) return 2;
  char *end=NULL; RDCSelectedCase=strtol(argv[1],&end,10);
  if (!end || *end || end==argv[1] || RDCSelectedCase<0 || RDCSelectedCase>7) return 2;
  @autoreleasepool {
    NSUInteger checks=0;
    RDCCheck("missing_class_refuses_without_query",^BOOL{
      RDCReset();
      return RDCReplyMatches(RDCCapturedCapabilityPreflightForClass(Nil),NO,nil,@"runtime_class_missing") &&
        RDCSharedCalls==0 && RDCGetterCalls==0 && RDCVersionCalls==0;
    },&checks);
    RDCCheck("missing_session_preserves_unknown_version",^BOOL{
      RDCReset(); RDCMockSession=nil;
      return RDCReplyMatches(RDCCapturedCapabilityPreflightForClass(RDCMockRunner.class),NO,nil,@"session_missing") &&
        RDCSharedCalls==1 && RDCGetterCalls==0 && RDCVersionCalls==0;
    },&checks);
    RDCCheck("missing_capabilities_preserves_unknown_version",^BOOL{
      RDCReset(); RDCMockCapabilities=nil;
      return RDCReplyMatches(RDCCapturedCapabilityPreflightForClass(RDCMockRunner.class),NO,nil,@"capabilities_missing") &&
        RDCSharedCalls==1 && RDCGetterCalls==1 && RDCVersionCalls==0;
    },&checks);
    RDCCheck("wrong_getter_abis_never_invoke_wrong_selector",^BOOL{
      RDCReset();
      BOOL shared=RDCReplyMatches(RDCCapturedCapabilityPreflightForClass(RDCWrongSharedRunner.class),
          NO,nil,@"shared_session_abi_mismatch") && RDCWrongCalls==0 && RDCSharedCalls==0;
      RDCReset();
      BOOL declared=RDCReplyMatches(RDCCapturedCapabilityPreflightForClass(RDCWrongGetterRunner.class),
          NO,nil,@"capabilities_getter_abi_mismatch") &&
        RDCSharedCalls==0 && RDCWrongCalls==0 && RDCGetterCalls==0;
      RDCReset(); RDCMockSession=[RDCWrongGetterRunner new];
      BOOL actual=RDCReplyMatches(RDCCapturedCapabilityPreflightForClass(RDCMockRunner.class),
          NO,nil,@"capabilities_getter_abi_mismatch") &&
        RDCSharedCalls==1 && RDCWrongCalls==0 && RDCGetterCalls==0;
      return shared && declared && actual;
    },&checks);
    RDCCheck("wrong_version_return_or_argument_never_invokes_version",^BOOL{
      RDCReset(); RDCMockCapabilities=[RDCWrongVersionResult new];
      BOOL result=RDCReplyMatches(RDCCapturedCapabilityPreflightForClass(RDCMockRunner.class),
          NO,nil,@"version_abi_mismatch") && RDCWrongCalls==0 && RDCVersionCalls==0;
      RDCReset(); RDCMockCapabilities=[RDCWrongVersionArgument new];
      BOOL argument=RDCReplyMatches(RDCCapturedCapabilityPreflightForClass(RDCMockRunner.class),
          NO,nil,@"version_abi_mismatch") && RDCWrongCalls==0 && RDCVersionCalls==0;
      return result && argument;
    },&checks);
    RDCCheck("versions_zero_and_one_refuse_with_advertised_value",^BOOL{
      RDCReset(); RDCMockVersion=0;
      BOOL zero=RDCReplyMatches(RDCCapturedCapabilityPreflightForClass(RDCMockRunner.class),
          NO,@0,@"version_below_required") && RDCVersionCalls==1;
      RDCReset(); RDCMockVersion=1;
      BOOL one=RDCReplyMatches(RDCCapturedCapabilityPreflightForClass(RDCMockRunner.class),
          NO,@1,@"version_below_required") && RDCVersionCalls==1;
      return zero && one;
    },&checks);
    RDCCheck("version_two_accepts_exact_capability_key",^BOOL{
      RDCReset();
      return RDCReplyMatches(RDCCapturedCapabilityPreflightForClass(RDCMockRunner.class),YES,@2,@"available") &&
        RDCSharedCalls==1 && RDCGetterCalls==1 && RDCVersionCalls==1 && RDCWrongCalls==0 &&
        [RDCObservedKey isEqualToString:@"HID event recording"];
    },&checks);
    RDCCheck("query_exceptions_refuse_without_details",^BOOL{
      BOOL result=YES;
      for (NSUInteger stage=1;stage<=3;stage++) {
        RDCReset(); RDCExceptionStage=stage;
        NSDictionary *reply=RDCCapturedCapabilityPreflightForClass(RDCMockRunner.class);
        result=result && RDCReplyMatches(reply,NO,nil,@"preflight_exception") &&
          RDCSharedCalls==1 && RDCGetterCalls==(stage>=2 ? 1u : 0u) &&
          RDCVersionCalls==(stage==3 ? 1u : 0u) && RDCWrongCalls==0;
      }
      return result;
    },&checks);
    if (checks!=1 || RDCCaseOrdinal!=8) return 2;
    printf("{\"checks\":%lu,\"passed\":%lu,\"failed\":0}\n",
           (unsigned long)checks,(unsigned long)checks);
  }
  return 0;
}
