#import <CoreFoundation/CoreFoundation.h>
#import "RDCExplicitContacts.inc"
#import "XCUIApplication.h"
#import "XCUIElement+FBUtilities.h"
#import "FBXCTestDaemonsProxy.h"

@protocol RDCQualificationSnapshot <NSObject>
- (CGRect)eventSynthesisFrame;
@end

static id<FBResponsePayload> RDCQualificationRefuse(NSString *message) {
  return FBResponseWithUnknownError([NSError errorWithDomain:@"RDCCapturedQualification" code:1
      userInfo:@{NSLocalizedDescriptionKey:message}]);
}
static BOOL RDCQualificationNumber(id value, double *out) {
  if (![value isKindOfClass:NSNumber.class] ||
      CFGetTypeID((__bridge CFTypeRef)value)==CFBooleanGetTypeID()) return NO;
  double number=[value doubleValue];
  if (!isfinite(number)) return NO;
  *out=number; return YES;
}
static BOOL RDCQualificationFields(id value, NSArray<NSString *> *fields) {
  return [value isKindOfClass:NSDictionary.class] &&
    [[NSSet setWithArray:[value allKeys]] isEqualToSet:[NSSet setWithArray:fields]];
}
static id<FBResponsePayload> RDCQualificationCaptured(XCUIApplication *application,id raw) {
  if (!FBConfiguration.sharedInstance.rdcCapturedStreamsQualificationEnabled ||
      ![application.bundleID isEqualToString:@"org.tocministries.rdc.mobile"])
    return RDCQualificationRefuse(@"Captured stream qualification is unavailable for this session or app.");
  NSDictionary *capability=RDCCapturedCapabilityPreflight();
  if (![capability[@"available"] boolValue]) {
    id advertised=capability[@"advertised_version"];
    NSString *version=[advertised isKindOfClass:NSNumber.class] ? [advertised stringValue] : @"unavailable";
    return RDCQualificationRefuse([NSString stringWithFormat:
      @"Captured playback unavailable (%@): HID event recording version 2 required; advertised version %@. No input submitted.",
      capability[@"reason"],version]);
  }
  if (!RDCQualificationFields(raw,@[@"schema",@"dispatch",@"expected_frame",@"expected_orientation",@"frames"]))
    return RDCQualificationRefuse(@"Invalid bounded frame request.");
  double schema=0;
  id dispatch=raw[@"dispatch"];
  if (!RDCQualificationNumber(raw[@"schema"],&schema) || schema!=1 ||
      ![dispatch isKindOfClass:NSNumber.class] ||
      CFGetTypeID((__bridge CFTypeRef)dispatch)!=CFBooleanGetTypeID())
    return RDCQualificationRefuse(@"Invalid qualification mode.");
  BOOL submit=[dispatch boolValue];
  NSArray *input=raw[@"frames"];
  if (![input isKindOfClass:NSArray.class] || input.count<2 || input.count>128)
    return RDCQualificationRefuse(@"Expected 2 through 128 complete frames.");

  FBRDCActionMetricsScope *metrics=FBRDCCurrentActionPhaseMetrics();
  NSTimeInterval originStart=[metrics beginPhase:FBRDCActionPhaseOriginFrame];
  id snapshot=nil;
  UIInterfaceOrientation orientation=UIInterfaceOrientationUnknown;
  @try {
    snapshot=application.fb_standardSnapshot;
    orientation=application.interfaceOrientation;
  } @finally {
    [metrics endPhase:FBRDCActionPhaseOriginFrame startedAt:originStart];
  }
  SEL selector=@selector(eventSynthesisFrame);
  NSMethodSignature *signature=[snapshot methodSignatureForSelector:selector];
  if (![snapshot respondsToSelector:selector] || signature.numberOfArguments!=2 ||
      strcmp(signature.methodReturnType,@encode(CGRect)))
    return RDCQualificationRefuse(@"Native event synthesis frame is unavailable.");
  CGRect frame=[(id<RDCQualificationSnapshot>)snapshot eventSynthesisFrame];
  if (!isfinite(frame.origin.x) || !isfinite(frame.origin.y) ||
      !isfinite(frame.size.width) || !isfinite(frame.size.height) ||
      frame.size.width<=0 || frame.size.height<=0 || orientation<1 || orientation>4)
    return RDCQualificationRefuse(@"Native frame or orientation is invalid.");
  NSArray *actual=@[@(frame.origin.x),@(frame.origin.y),@(frame.size.width),@(frame.size.height)];
  id expected=raw[@"expected_frame"];
  double expectedOrientation=0;
  if (!RDCQualificationNumber(raw[@"expected_orientation"],&expectedOrientation))
    return RDCQualificationRefuse(@"Expected orientation is invalid.");
  if (submit || expected!=NSNull.null) {
    if (![expected isKindOfClass:NSArray.class] || [expected count]!=4 ||
        expectedOrientation!=orientation)
      return RDCQualificationRefuse(@"Observed native frame binding is missing.");
    for (NSUInteger i=0;i<4;i++) {
      double value=0;
      if (!RDCQualificationNumber(expected[i],&value) || fabs(value-[actual[i] doubleValue])>.0001)
        return RDCQualificationRefuse(@"Native frame changed since construction probe.");
    }
  } else if (expectedOrientation!=0) {
    return RDCQualificationRefuse(@"Construction probe orientation must be zero.");
  }

  NSTimeInterval buildStart=[metrics beginPhase:FBRDCActionPhaseRecordConstruction];
  NSDictionary *plan=nil; NSError *error=nil;
  @try {
    RDCRecapDraftFrame frames[128]={0};
    for (NSUInteger i=0;i<input.count;i++) {
      id row=input[i]; double milliseconds=0;
      if (!RDCQualificationFields(row,@[@"at_ms",@"contacts"]) ||
          !RDCQualificationNumber(row[@"at_ms"],&milliseconds) ||
          milliseconds<0 || milliseconds>2000 || floor(milliseconds)!=milliseconds)
        return RDCQualificationRefuse(@"Invalid frame time.");
      NSArray *contacts=row[@"contacts"];
      if (![contacts isKindOfClass:NSArray.class] || contacts.count<1 || contacts.count>5)
        return RDCQualificationRefuse(@"Invalid complete contact frame.");
      frames[i].offsetSeconds=milliseconds/1000.0;
      frames[i].count=contacts.count;
      for (NSUInteger j=0;j<contacts.count;j++) {
        id c=contacts[j];double identifier=0,phase=0,x=0,y=0;
        if (!RDCQualificationFields(c,@[@"id",@"phase",@"x",@"y"]) ||
            !RDCQualificationNumber(c[@"id"],&identifier) ||
            identifier<1 || identifier>5 || floor(identifier)!=identifier ||
            !RDCQualificationNumber(c[@"phase"],&phase) ||
            phase<0 || phase>4 || floor(phase)!=phase ||
            !RDCQualificationNumber(c[@"x"],&x) || !RDCQualificationNumber(c[@"y"],&y))
          return RDCQualificationRefuse(@"Invalid contact identity, phase or point.");
        frames[i].contacts[j]=(RDCRecapDraftContact){
          (uint32_t)identifier,
          CGPointMake((x-frame.origin.x)/frame.size.width,(y-frame.origin.y)/frame.size.height),
          (RDCRecapDraftPhase)(uint32_t)phase};
      }
    }
    uint32_t used=0;
    if (!RDCRecapDraftValidateFrames(frames,input.count,&used,NULL,&error))
      return FBResponseWithUnknownError(error);
    [metrics addActionSources:__builtin_popcount(used)];
    plan=RDCRecapDraftCreatePlan(frames,input.count,frame,orientation,nil,&error);
  } @finally {
    [metrics endPhase:FBRDCActionPhaseRecordConstruction startedAt:buildStart];
  }
  if (!plan) return FBResponseWithUnknownError(error);
  if (![application.bundleID isEqualToString:@"org.tocministries.rdc.mobile"] ||
      !FBConfiguration.sharedInstance.rdcCapturedStreamsQualificationEnabled)
    return RDCQualificationRefuse(@"Qualification admission changed before input.");
  if (submit) {
    if (application.state != XCUIApplicationStateRunningForeground)
      return RDCQualificationRefuse(@"Fixture is no longer foreground.");
    NSTimeInterval recheckStart=[metrics beginPhase:FBRDCActionPhaseOriginFrame];
    BOOL current=NO;
    @try {
      id latest=application.fb_standardSnapshot;
      NSMethodSignature *latestSignature=[latest methodSignatureForSelector:selector];
      if ([latest respondsToSelector:selector] && latestSignature.numberOfArguments==2 &&
          !strcmp(latestSignature.methodReturnType,@encode(CGRect))) {
        CGRect latestFrame=[(id<RDCQualificationSnapshot>)latest eventSynthesisFrame];
        current=CGRectEqualToRect(latestFrame,frame) && application.interfaceOrientation==orientation
          && application.state==XCUIApplicationStateRunningForeground;
      }
    } @finally {
      [metrics endPhase:FBRDCActionPhaseOriginFrame startedAt:recheckStart];
    }
    if (!current) return RDCQualificationRefuse(@"Fixture geometry changed before input.");
  }
  NSTimeInterval start=NSProcessInfo.processInfo.systemUptime;
  if (submit && ![FBXCTestDaemonsProxy synthesizeEventWithRecord:plan[@"eventRecord"] error:&error])
    return FBResponseWithUnknownError(error);
  NSTimeInterval elapsed=(NSProcessInfo.processInfo.systemUptime-start)*1000;
  return FBResponseWithObject(@{@"schema":@1,@"dispatched":@(submit),
    @"captured_stream":plan[@"proof"],@"native_frame":actual,
    @"orientation":@(orientation),@"native_synthesis_ms":@(elapsed),
    @"cleanup_record_prepared":@YES,@"frame_revalidated_before_input":@(submit)});
}
