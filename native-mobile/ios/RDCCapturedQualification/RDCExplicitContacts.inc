/*
 * CONSTRUCTION-ONLY DRAFT. Not compiled, run, or dispatched.
 * Native evidence: native-dispatch-static-20261125.md.
 * Qualification only. Caller must gate default-off and exact retained physical
 * iPad OS/build plus the qualification fixture bundle. No automatic fallback.
 *
 * Input points are normalized to the target snapshot (0..1). Pass that
 * snapshot's eventSynthesisFrame and its element's interfaceOrientation,
 * exactly as installed XCUIElement event-stream playback does.
 *
 * The result contains eventRecord and cancellationRecord. The caller owns
 * dispatch through its existing authorized XCTest event synthesizer.
 * Cancellation before submission means discard both records. Cancellation
 * during playback must wait for the bounded stream's native completion/tail,
 * then submit cancellationRecord through the same serialized transport.
 * This helper cannot promise cleanup after transport loss or process death.
 * No event-system client, direct post, entitlement change, or OS patch exists here.
 */
#import <Foundation/Foundation.h>
#import "RDCCapturedCapability.inc"
#import <CoreGraphics/CoreGraphics.h>
#import <TargetConditionals.h>
#import <objc/runtime.h>
#import <dlfcn.h>
#import <mach/mach_time.h>
#import <math.h>
#import <stdint.h>
#import <string.h>

#if !__has_feature(objc_arc)
#error "RDCRecapDraft requires ARC."
#endif

typedef struct __IOHIDEvent *RDCRecapHIDRef;
typedef NS_ENUM(uint32_t, RDCRecapDraftPhase) {
  RDCRecapDraftBegan, RDCRecapDraftMoved, RDCRecapDraftStationary,
  RDCRecapDraftEnded, RDCRecapDraftCancelled
};
typedef struct {
  uint32_t identifier; // Stable 1..5 for the whole record. Never reused.
  CGPoint unitPoint;
  RDCRecapDraftPhase phase;
} RDCRecapDraftContact;
typedef struct {
  double offsetSeconds;
  NSUInteger count;
  RDCRecapDraftContact contacts[5]; // All active contacts, plus this frame's releases.
} RDCRecapDraftFrame;

@protocol RDCRecapDraftNativeAPI <NSObject>
+ (id)alloc;
- (id)init;
+ (id)touchScreenDigitizerSender;
+ (id)eventWithHIDEvent:(RDCRecapHIDRef)event
    deliveryTimeStamp:(uint64_t)timestamp
    senderProperties:(id)sender preActions:(id)actions;
+ (id)eventStreamWithData:(NSData *)data error:(NSError **)error;
- (id)environment;
- (NSDictionary *)properties;
- (uint64_t)machAbsoluteTimeForTimeInterval:(double)seconds;
- (void)setEvents:(NSArray *)events;
- (NSArray *)events;
- (NSData *)dataRepresentation;
- (RDCRecapHIDRef)hidEvent;
- (uint64_t)deliveryTimestamp;
- (id)initForEventStream:(NSData *)data frame:(CGRect)frame speed:(double)speed;
- (id)initWithName:(NSString *)name displayID:(uint64_t)display
    interfaceOrientation:(int64_t)orientation;
- (void)addPointerEventPath:(id)path;
@end

// Constants bound to the matching OS's digitizer constructors/field accessors.
// Recap default parent transducer=2, finger=2; event type=11.
// Options 0x40 is the observed Recap constructor value, not an inferred name.
enum {
  RDCRange = 1u, RDCTouch = 2u, RDCPosition = 4u,
  RDCIdentity = 32u, RDCCancel = 128u,
  RDCObservedRecapOptions = 0x40, RDCBuiltIn = 4,
  RDCX = 0xB0000, RDCY = 0xB0001, RDCTransducerType = 0xB0004,
  RDCIndex = 0xB0005, RDCIdentityField = 0xB0006,
  RDCMask = 0xB0007, RDCRangeField = 0xB0008, RDCTouchField = 0xB0009,
  RDCMajorRadius = 0xB0014, RDCMinorRadius = 0xB0015,
  RDCDisplayIntegrated = 0xB0019
};

typedef struct {
  RDCRecapHIDRef (*hand)(CFAllocatorRef,uint64_t,uint32_t,uint32_t,uint32_t,
                         uint32_t,uint32_t,double,double,double,double,double,
                         uint32_t,uint32_t,uint32_t);
  RDCRecapHIDRef (*finger)(CFAllocatorRef,uint64_t,uint32_t,uint32_t,uint32_t,
                           double,double,double,double,double,
                           uint32_t,uint32_t,uint32_t);
  void (*append)(RDCRecapHIDRef,RDCRecapHIDRef,uint32_t);
  void (*setInteger)(RDCRecapHIDRef,uint32_t,CFIndex);
  void (*setFloat)(RDCRecapHIDRef,uint32_t,double);
  CFIndex (*getInteger)(RDCRecapHIDRef,uint32_t);
  double (*getFloat)(RDCRecapHIDRef,uint32_t);
  CFArrayRef (*children)(RDCRecapHIDRef);
  Class streamClass, eventClass, senderClass, pathClass, recordClass;
} RDCRecapDraftNative;

static id RDCRecapDraftFail(NSError **error, NSString *reason) {
  if (error) *error = [NSError errorWithDomain:@"RDCRecapDraft" code:1
      userInfo:@{NSLocalizedDescriptionKey:reason}];
  return nil;
}
static BOOL RDCRecapDraftABI(Class cls, BOOL classMethod, NSString *name,
                             NSArray<NSString *> *types) {
  if (!cls) return NO;
  SEL sel = NSSelectorFromString(name);
  Method m = classMethod ? class_getClassMethod(cls, sel)
                         : class_getInstanceMethod(cls, sel);
  if (!m) return NO;
  NSMethodSignature *s = [NSMethodSignature signatureWithObjCTypes:method_getTypeEncoding(m)];
  if (s.numberOfArguments != types.count + 1 ||
      strcmp(s.methodReturnType, types[0].UTF8String)) return NO;
  for (NSUInteger i=1; i<types.count; i++)
    if (strcmp([s getArgumentTypeAtIndex:i+1],types[i].UTF8String)) return NO;
  return YES;
}
static BOOL RDCRecapDraftTouching(RDCRecapDraftPhase phase) {
  return phase < RDCRecapDraftEnded;
}
static uint32_t RDCRecapDraftMask(RDCRecapDraftPhase phase) {
  switch (phase) {
    case RDCRecapDraftBegan: return RDCRange|RDCTouch|RDCIdentity;
    case RDCRecapDraftMoved: return RDCPosition;
    case RDCRecapDraftStationary: return 0;
    case RDCRecapDraftEnded: return RDCRange|RDCTouch|RDCIdentity;
    case RDCRecapDraftCancelled: return RDCRange|RDCTouch|RDCIdentity|RDCCancel;
  }
  return 0;
}

// Pure bounded validation. No native private class, I/O, or dispatch is touched.
// Exposed unchanged so the host harness can test the literal production logic.
BOOL RDCRecapDraftValidateFrames(const RDCRecapDraftFrame *frames,
    NSUInteger frameCount, uint32_t *everOut, CGPoint lastOut[6], NSError **error) {
  if (error) *error=nil;
  if (everOut) *everOut=0;
  if (lastOut) memset(lastOut,0,6*sizeof(*lastOut));
  if (!frames || frameCount<2 || frameCount>128) {
    RDCRecapDraftFail(error,@"Expected 2..128 complete frames.");
    return NO;
  }
  uint32_t active=0,ever=0;
  CGPoint last[6]={{0}};
  for (NSUInteger i=0; i<frameCount; i++) {
    RDCRecapDraftFrame f=frames[i];
    if (!isfinite(f.offsetSeconds) || f.offsetSeconds<0 || f.offsetSeconds>2.0 ||
        (i==0 && f.offsetSeconds!=0) ||
        (i>0 && f.offsetSeconds<=frames[i-1].offsetSeconds) || f.count<1 || f.count>5) {
      RDCRecapDraftFail(error,@"Invalid frame time or contact count.");
      return NO;
    }
    uint32_t present=0,next=active;
    for (NSUInteger j=0; j<f.count; j++) {
      RDCRecapDraftContact c=f.contacts[j];
      if (c.identifier<1 || c.identifier>5 || c.phase>RDCRecapDraftCancelled ||
          !isfinite(c.unitPoint.x) || !isfinite(c.unitPoint.y) ||
          c.unitPoint.x<0 || c.unitPoint.x>1 || c.unitPoint.y<0 || c.unitPoint.y>1) {
        RDCRecapDraftFail(error,@"Invalid contact ID, phase, or normalized location.");
        return NO;
      }
      uint32_t bit=1u<<c.identifier;
      if (present&bit) {
        RDCRecapDraftFail(error,@"Duplicate contact ID in a frame.");
        return NO;
      }
      present|=bit;
      if (c.phase==RDCRecapDraftBegan) {
        if (ever&bit) {
          RDCRecapDraftFail(error,@"Contact IDs cannot be restarted or reused.");
          return NO;
        }
        ever|=bit; next|=bit;
      } else {
        if (!(active&bit)) {
          RDCRecapDraftFail(error,@"Continuation has no active contact.");
          return NO;
        }
        if (c.phase==RDCRecapDraftStationary && !CGPointEqualToPoint(c.unitPoint,last[c.identifier])) {
          RDCRecapDraftFail(error,@"Stationary contact changed location.");
          return NO;
        }
        if (!RDCRecapDraftTouching(c.phase)) next&=~bit;
      }
      last[c.identifier]=c.unitPoint;
    }
    if ((present&active)!=active) {
      RDCRecapDraftFail(error,@"A full frame omitted an active contact.");
      return NO;
    }
    active=next;
  }
  if (active || !ever) {
    RDCRecapDraftFail(error,@"Every contact must explicitly end or cancel.");
    return NO;
  }
  if (everOut) *everOut=ever;
  if (lastOut) memcpy(lastOut,last,sizeof(last));
  return YES;
}

// Duration conversion can quantize increasing doubles to the same Mach tick.
// This literal helper rejects overflow and any non-increasing converted stamp.
BOOL RDCRecapDraftStrictTimestamp(uint64_t base, uint64_t durationTicks,
    BOOL hasPrevious, uint64_t previous, uint64_t *timestampOut) {
  if (!timestampOut) return NO;
  *timestampOut=0;
  if (UINT64_MAX-base<durationTicks) return NO;
  uint64_t timestamp=base+durationTicks;
  if (hasPrevious && timestamp<=previous) return NO;
  *timestampOut=timestamp;
  return YES;
}

static NSData *RDCRecapDraftEncode(RDCRecapDraftNative n,
    const RDCRecapDraftFrame *frames, NSUInteger count,
    BOOL (^cancelled)(void), NSError **error) {
  id<RDCRecapDraftNativeAPI> stream = [(id<RDCRecapDraftNativeAPI>)[n.streamClass alloc] init];
  id<RDCRecapDraftNativeAPI> environment = [stream environment];
  id<RDCRecapDraftNativeAPI> sender = [(Class<RDCRecapDraftNativeAPI>)n.senderClass touchScreenDigitizerSender];
  if (!stream || !environment || !sender ||
      !RDCRecapDraftABI([environment class],NO,@"machAbsoluteTimeForTimeInterval:",@[@"Q",@"d"]))
    return RDCRecapDraftFail(error,@"Native stream environment or sender unavailable.");
  NSDictionary *senderProperties=[sender properties];
  if (![senderProperties isKindOfClass:NSDictionary.class])
    return RDCRecapDraftFail(error,@"Native sender properties are unavailable.");
  id displayValue=senderProperties[@"DisplayIntegrated"], builtInValue=senderProperties[@"Built-In"];
  if (![displayValue isKindOfClass:NSNumber.class] ||
      ![builtInValue isKindOfClass:NSNumber.class] ||
      ![displayValue boolValue] || ![builtInValue boolValue])
    return RDCRecapDraftFail(error,@"Required native integrated-display sender properties are unavailable.");
  uint32_t displayIntegrated=[displayValue boolValue], builtIn=[builtInValue boolValue];
  if ([environment machAbsoluteTimeForTimeInterval:0.0]!=0 ||
      [environment machAbsoluteTimeForTimeInterval:1.0]==0)
    return RDCRecapDraftFail(error,@"Native duration-to-clock conversion is invalid.");
  uint64_t base = mach_absolute_time();
  uint64_t stamps[128] = {0};
  NSMutableArray *events = [NSMutableArray arrayWithCapacity:count];
  for (NSUInteger i=0; i<count; i++) {
    if (cancelled && cancelled()) return RDCRecapDraftFail(error,@"Cancelled before submission.");
    uint64_t delta = [environment machAbsoluteTimeForTimeInterval:frames[i].offsetSeconds];
    uint64_t ts=0;
    if (!RDCRecapDraftStrictTimestamp(base,delta,i>0,i>0 ? stamps[i-1] : 0,&ts))
      return RDCRecapDraftFail(error,@"Converted native timestamps overflow or fail to increase.");
    stamps[i]=ts;
    uint32_t mask=0; BOOL touching=NO;
    for (NSUInteger j=0; j<frames[i].count; j++) {
      mask |= RDCRecapDraftMask(frames[i].contacts[j].phase);
      touching |= RDCRecapDraftTouching(frames[i].contacts[j].phase);
    }
    RDCRecapHIDRef parent=n.hand(kCFAllocatorDefault,ts,2,0,0,mask,0,0,0,0,0,0,0,touching,RDCObservedRecapOptions);
    if (!parent) return RDCRecapDraftFail(error,@"Native hand allocation failed.");
    @try {
      n.setInteger(parent,RDCDisplayIntegrated,displayIntegrated);
      n.setInteger(parent,RDCBuiltIn,builtIn);
      for (NSUInteger j=0; j<frames[i].count; j++) {
        RDCRecapDraftContact c=frames[i].contacts[j];
        uint32_t on=RDCRecapDraftTouching(c.phase);
        RDCRecapHIDRef child=n.finger(kCFAllocatorDefault,ts,c.identifier,c.identifier,
            RDCRecapDraftMask(c.phase),c.unitPoint.x,c.unitPoint.y,0,0,0,on,on,RDCObservedRecapOptions);
        if (!child) return RDCRecapDraftFail(error,@"Native finger allocation failed.");
        @try {
          n.setFloat(child,RDCMajorRadius,on ? 5.0 : 0.0);
          n.setFloat(child,RDCMinorRadius,on ? 5.0 : 0.0);
          n.append(parent,child,0);
        } @finally { CFRelease(child); }
      }
      id event=[(Class<RDCRecapDraftNativeAPI>)n.eventClass
          eventWithHIDEvent:parent deliveryTimeStamp:ts senderProperties:sender preActions:nil];
      if (!event) return RDCRecapDraftFail(error,@"Native event wrapping failed.");
      [events addObject:event];
    } @finally { CFRelease(parent); }
  }
  [stream setEvents:events];
  NSData *data=[stream dataRepresentation];
  if (![data isKindOfClass:NSData.class] || data.length<6 || data.length>1024*1024 ||
      memcmp(data.bytes,"RECAP0",6))
    return RDCRecapDraftFail(error,@"Native event-stream encoding failed.");
  NSError *decodeError=nil;
  id<RDCRecapDraftNativeAPI> decoded=[(Class<RDCRecapDraftNativeAPI>)n.streamClass
      eventStreamWithData:data error:&decodeError];
  NSArray *readback=[decoded events];
  if (!decoded || decodeError || readback.count!=count)
    return RDCRecapDraftFail(error,@"Native event-stream round trip failed.");
  // Read actual decoded child IDs and states. Array slots never define identity.
  for (NSUInteger i=0; i<count; i++) {
    id<RDCRecapDraftNativeAPI> event=readback[i];
    if ([event deliveryTimestamp]!=stamps[i])
      return RDCRecapDraftFail(error,@"Round trip changed event timing.");
    RDCRecapHIDRef parent=[event hidEvent];
    uint32_t parentMask=0; BOOL parentTouch=NO;
    for (NSUInteger j=0;j<frames[i].count;j++) {
      parentMask|=RDCRecapDraftMask(frames[i].contacts[j].phase);
      parentTouch|=RDCRecapDraftTouching(frames[i].contacts[j].phase);
    }
    if (!parent || n.getInteger(parent,RDCTransducerType)!=2 ||
        !!n.getInteger(parent,RDCRangeField) ||
        !!n.getInteger(parent,RDCTouchField)!=parentTouch ||
        (uint32_t)n.getInteger(parent,RDCMask)!=parentMask ||
        !!n.getInteger(parent,RDCDisplayIntegrated)!=displayIntegrated ||
        !!n.getInteger(parent,RDCBuiltIn)!=builtIn)
      return RDCRecapDraftFail(error,@"Round trip changed parent digitizer metadata.");
    CFArrayRef children=parent ? n.children(parent) : NULL;
    if (!children || CFArrayGetCount(children)!=(CFIndex)frames[i].count)
      return RDCRecapDraftFail(error,@"Round trip changed the contact count.");
    uint32_t seen=0;
    for (CFIndex j=0; j<CFArrayGetCount(children); j++) {
      RDCRecapHIDRef child=(RDCRecapHIDRef)CFArrayGetValueAtIndex(children,j);
      CFIndex identifier=n.getInteger(child,RDCIndex);
      if (identifier<1 || identifier>5 || (seen&(1u<<identifier)))
        return RDCRecapDraftFail(error,@"Round trip produced invalid contact IDs.");
      seen|=1u<<identifier;
      const RDCRecapDraftContact *expected=NULL;
      for (NSUInteger k=0; k<frames[i].count; k++)
        if (frames[i].contacts[k].identifier==identifier) expected=&frames[i].contacts[k];
      if (!expected) return RDCRecapDraftFail(error,@"Round trip changed contact identity.");
      BOOL on=RDCRecapDraftTouching(expected->phase);
      double x=n.getFloat(child,RDCX), y=n.getFloat(child,RDCY);
      if (n.getInteger(child,RDCIdentityField)!=identifier ||
          !!n.getInteger(child,RDCRangeField)!=on || !!n.getInteger(child,RDCTouchField)!=on ||
          (uint32_t)n.getInteger(child,RDCMask)!=RDCRecapDraftMask(expected->phase) ||
          !isfinite(x) || !isfinite(y) ||
          fabs(x-expected->unitPoint.x)>1.0/32768.0 ||
          fabs(y-expected->unitPoint.y)>1.0/32768.0)
        return RDCRecapDraftFail(error,@"Round trip changed contact identity, phase, or location.");
    }
  }
  return data;
}

NSDictionary *RDCRecapDraftCreatePlan(const RDCRecapDraftFrame *input,
    NSUInteger frameCount, CGRect eventSynthesisFrame, int64_t interfaceOrientation,
    BOOL (^cancelled)(void), NSError **error) {
  if (error) *error=nil;
#if !TARGET_OS_IOS || TARGET_OS_MACCATALYST || TARGET_OS_SIMULATOR || !defined(__arm64__) || !__LP64__
  return RDCRecapDraftFail(error,@"Draft is scoped to the reviewed physical iOS runtime.");
#else
  @try {
    NSDictionary *capability=RDCCapturedCapabilityPreflight();
    if (![capability[@"available"] boolValue])
      return RDCRecapDraftFail(error,@"Captured playback requires an available HID event recording capability at version 2 or newer.");
    if (!input || frameCount<2 || frameCount>128)
      return RDCRecapDraftFail(error,@"Expected 2..128 complete frames.");
    if (cancelled && cancelled()) return RDCRecapDraftFail(error,@"Cancelled before construction.");
    double rectValues[]={eventSynthesisFrame.origin.x,eventSynthesisFrame.origin.y,
        eventSynthesisFrame.size.width,eventSynthesisFrame.size.height};
    for (NSUInteger i=0;i<4;i++)
      if (!isfinite(rectValues[i]) || rectValues[i]<0 || rectValues[i]>8192)
        return RDCRecapDraftFail(error,@"Invalid event synthesis frame.");
    if (eventSynthesisFrame.size.width<=0 || eventSynthesisFrame.size.height<=0 ||
        interfaceOrientation<1 || interfaceOrientation>4)
      return RDCRecapDraftFail(error,@"Invalid frame size or orientation.");
    RDCRecapDraftFrame frames[128];
    memcpy(frames,input,frameCount*sizeof(*frames));
    uint32_t ever=0;
    CGPoint last[6]={{0}};
    if (!RDCRecapDraftValidateFrames(frames,frameCount,&ever,last,error)) return nil;
    if (cancelled && cancelled()) return RDCRecapDraftFail(error,@"Cancelled before submission.");

    static void *recapHandle,*ioHandle;
    static dispatch_once_t once;
    dispatch_once(&once,^{
      recapHandle=dlopen("/System/Library/PrivateFrameworks/Recap.framework/Recap",RTLD_NOW|RTLD_LOCAL);
      ioHandle=dlopen("/System/Library/Frameworks/IOKit.framework/Versions/A/IOKit",RTLD_NOW|RTLD_LOCAL);
    }); // Native classes may outlive this call. Keep these framework handles loaded.
    if (!recapHandle || !ioHandle)
      return RDCRecapDraftFail(error,@"Required native library is unavailable.");
    RDCRecapDraftNative n={0};
#define RDC_LOAD(member,symbol) do { *(void **)(&n.member)=dlsym(ioHandle,symbol); \
    if (!n.member) return RDCRecapDraftFail(error,@"Required native HID constructor/accessor is unavailable."); } while (0)
    RDC_LOAD(hand,"IOHIDEventCreateDigitizerEvent");
    RDC_LOAD(finger,"IOHIDEventCreateDigitizerFingerEvent");
    RDC_LOAD(append,"IOHIDEventAppendEvent");
    RDC_LOAD(setInteger,"IOHIDEventSetIntegerValue");
    RDC_LOAD(setFloat,"IOHIDEventSetFloatValue");
    RDC_LOAD(getInteger,"IOHIDEventGetIntegerValue");
    RDC_LOAD(getFloat,"IOHIDEventGetFloatValue");
    RDC_LOAD(children,"IOHIDEventGetChildren");
#undef RDC_LOAD
    n.streamClass=NSClassFromString(@"RCPEventStream");
    n.eventClass=NSClassFromString(@"RCPEvent");
    n.senderClass=NSClassFromString(@"RCPEventSenderProperties");
    n.pathClass=NSClassFromString(@"XCPointerEventPath");
    n.recordClass=NSClassFromString(@"XCSynthesizedEventRecord");
    NSString *rect=[NSString stringWithUTF8String:@encode(CGRect)];
    BOOL abi=
      RDCRecapDraftABI(n.streamClass,NO,@"init",@[@"@"]) &&
      RDCRecapDraftABI(n.streamClass,NO,@"environment",@[@"@"]) &&
      RDCRecapDraftABI(n.streamClass,NO,@"setEvents:",@[@"v",@"@"]) &&
      RDCRecapDraftABI(n.streamClass,NO,@"events",@[@"@"]) &&
      RDCRecapDraftABI(n.streamClass,NO,@"dataRepresentation",@[@"@"]) &&
      RDCRecapDraftABI(n.streamClass,YES,@"eventStreamWithData:error:",@[@"@",@"@",@"^@"]) &&
      RDCRecapDraftABI(n.eventClass,YES,@"eventWithHIDEvent:deliveryTimeStamp:senderProperties:preActions:",
          @[@"@",@"^{__IOHIDEvent=}",@"Q",@"@",@"@"]) &&
      RDCRecapDraftABI(n.eventClass,NO,@"hidEvent",@[@"^{__IOHIDEvent=}"]) &&
      RDCRecapDraftABI(n.eventClass,NO,@"deliveryTimestamp",@[@"Q"]) &&
      RDCRecapDraftABI(n.senderClass,YES,@"touchScreenDigitizerSender",@[@"@"]) &&
      RDCRecapDraftABI(n.senderClass,NO,@"properties",@[@"@"]) &&
      RDCRecapDraftABI(n.pathClass,NO,@"initForEventStream:frame:speed:",@[@"@",@"@",rect,@"d"]) &&
      RDCRecapDraftABI(n.recordClass,NO,@"initWithName:displayID:interfaceOrientation:",@[@"@",@"@",@"Q",@"q"]) &&
      RDCRecapDraftABI(n.recordClass,NO,@"addPointerEventPath:",@[@"v",@"@"]);
    if (!abi) return RDCRecapDraftFail(error,@"Installed native selector ABI differs from reviewed evidence.");

    RDCRecapDraftFrame cleanup={0};
    for (uint32_t identifier=1; identifier<=5; identifier++) if (ever&(1u<<identifier))
      cleanup.contacts[cleanup.count++]=(RDCRecapDraftContact){identifier,last[identifier],RDCRecapDraftCancelled};
    NSData *cleanupData=RDCRecapDraftEncode(n,&cleanup,1,cancelled,error);
    if (!cleanupData) return nil;
    NSData *data=RDCRecapDraftEncode(n,frames,frameCount,cancelled,error);
    if (!data) return nil;
    if (cancelled && cancelled()) return RDCRecapDraftFail(error,@"Cancelled before submission.");
    id (^makeRecord)(NSData *,NSString *)=^id(NSData *bytes,NSString *name) {
      id path=[(id<RDCRecapDraftNativeAPI>)[n.pathClass alloc]
          initForEventStream:bytes frame:eventSynthesisFrame speed:1.0];
      id<RDCRecapDraftNativeAPI> record=[(id<RDCRecapDraftNativeAPI>)[n.recordClass alloc]
          initWithName:name displayID:0 interfaceOrientation:interfaceOrientation];
      if (!path || !record) return nil;
      [record addPointerEventPath:path];
      return record;
    };
    id cleanupRecord=makeRecord(cleanupData,@"rdc-explicit-contacts-cancel");
    id record=makeRecord(data,@"rdc-explicit-contacts");
    if (!record || !cleanupRecord) return RDCRecapDraftFail(error,@"Native captured-record creation failed.");
    return @{@"eventRecord":record,@"cancellationRecord":cleanupRecord,
      @"proof":@{@"format":@"RECAP0",@"frameCount":@(frameCount),
                 @"durationMs":@(frames[frameCount-1].offsetSeconds*1000.0),
                 @"serializedBytes":@(data.length),@"decodedContactIdentityVerified":@YES,
                 @"finalActiveCount":@0}};
  } @catch (NSException *exception) {
    return RDCRecapDraftFail(error,@"Native construction raised an exception; no event was submitted.");
  }
#endif
}
