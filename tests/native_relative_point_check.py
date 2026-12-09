"""Execute the real native screenPoint method against rotated-basis fixtures.

The fixtures model XCTest's resolved native coordinates; they do not assert
physical input or timing qualification. Usage: python <script> <WDA root>.
"""
from pathlib import Path
import subprocess
import sys
import tempfile

src=(Path(sys.argv[1])/'WebDriverAgentLib/Utilities/FBW3CActionsSynthesizer.m').read_text()
a=src.index('- (CGPoint)screenPoint\n{')
b=src.index('\n- (nullable XCUICoordinate *)positionWithError:',a)
method=src[a:b]
prefix=r'''
#import <Foundation/Foundation.h>
#import <CoreGraphics/CoreGraphics.h>
#import <math.h>
static NSString *const FB_ACTION_ITEM_KEY_ORIGIN=@"origin";
static NSString *const FB_ACTION_ITEM_KEY_X=@"x";
static NSString *const FB_ACTION_ITEM_KEY_Y=@"y";
static NSString *const FB_ORIGIN_TYPE_POINTER=@"pointer";
static NSString *const FBInvalidArgumentException=@"FBInvalidArgumentException";
static int checks=0,failures=0;
#define CHECK(v,m) do{checks++;if(!(v)){failures++;fprintf(stderr,"FAIL %s\n",m);}}while(0)
@interface XCUIElement:NSObject @end
@implementation XCUIElement @end
@interface FBW3CGestureItem:NSObject
@property(strong) id rdcStableRecord;
@property BOOL rdcHasResolvedPoint;
@property CGPoint rdcResolvedPoint;
@property(strong) NSDictionary *actionItem;
@property(strong) FBW3CGestureItem *previousItem;
@property CGPoint nativePoint;
@property NSUInteger nativeReads;
@property(readonly) CGPoint screenPoint;
- (CGPoint)rdcDynamicScreenPoint;
@end
@interface FBPointerMoveItem:FBW3CGestureItem @end
@interface FBPointerDownItem:FBW3CGestureItem @end
@interface FBPointerPauseItem:FBW3CGestureItem @end
@interface FBPointerUpItem:FBW3CGestureItem @end
@implementation FBW3CGestureItem
- (CGPoint)rdcDynamicScreenPoint {self.nativeReads++;return self.nativePoint;}
'''
suffix=r'''
@end
@implementation FBPointerMoveItem @end
@implementation FBPointerDownItem @end
@implementation FBPointerPauseItem @end
@implementation FBPointerUpItem @end
static BOOL same(CGPoint a,CGPoint b){return a.x==b.x&&a.y==b.y;}
static FBPointerMoveItem *initial(CGPoint point){
  FBPointerMoveItem *v=[FBPointerMoveItem new];v.rdcStableRecord=[NSObject new];
  v.actionItem=@{@"origin":[XCUIElement new]};v.nativePoint=point;return v;
}
static FBPointerMoveItem *relative(FBW3CGestureItem *prev, int x,int y, CGPoint resolved){
  FBPointerMoveItem *v=[FBPointerMoveItem new];v.rdcStableRecord=prev.rdcStableRecord;
  v.previousItem=prev;v.actionItem=@{@"origin":@"pointer",@"x":@(x),@"y":@(y)};
  v.nativePoint=resolved;return v;
}
int main(void){@autoreleasepool{
  // Rotated native-coordinate basis fixture; not measured app-space endpoints.
  FBPointerMoveItem *first=initial(CGPointMake(206,201));
  FBPointerMoveItem *horizontal=relative(first,52,0,CGPointMake(206,149));
  CHECK(same(horizontal.screenPoint,CGPointMake(206,149)),"nonzero horizontal offset retains native rotated basis");
  CHECK(horizontal.nativeReads==1,"nonzero waypoint resolved exactly once");
  CHECK(same(horizontal.screenPoint,CGPointMake(206,149))&&horizontal.nativeReads==1,"resolved point cached within record");
  FBPointerMoveItem *second=initial(CGPointMake(722,373));
  FBPointerMoveItem *vertical=relative(second,0,-57,CGPointMake(665,373));
  CHECK(same(vertical.screenPoint,CGPointMake(665,373)),"nonzero vertical offset retains native rotated basis");
  CHECK(vertical.nativeReads==1,"second contact independently resolved");
  FBPointerMoveItem *stationary=relative(first,0,0,CGPointMake(999,999));
  CHECK(same(stationary.screenPoint,CGPointMake(206,201))&&stationary.nativeReads==0,"stationary waypoint reuses native predecessor");
  for(Class kind in @[FBPointerDownItem.class,FBPointerPauseItem.class,FBPointerUpItem.class]){
    FBW3CGestureItem *v=[kind new];v.rdcStableRecord=first.rdcStableRecord;v.previousItem=first;v.actionItem=@{};
    CHECK(same(v.screenPoint,CGPointMake(206,201))&&v.nativeReads==0,"non-moving item reuses predecessor");
  }
  FBPointerMoveItem *bad=relative(first,1,2,CGPointMake(NAN,1));BOOL threw=NO;
  @try{(void)bad.screenPoint;}@catch(NSException *e){threw=[e.name isEqual:FBInvalidArgumentException];}
  CHECK(threw&&!bad.rdcHasResolvedPoint,"invalid native point refused before caching");
  FBPointerMoveItem *other=relative(first,-2,3,CGPointMake(209,203));
  CHECK(same(other.screenPoint,CGPointMake(209,203))&&other.nativeReads==1,"different orientation basis preserved");
  FBPointerMoveItem *legacy=[FBPointerMoveItem new];legacy.nativePoint=CGPointMake(5,6);
  CHECK(same(legacy.screenPoint,CGPointMake(5,6))&&legacy.nativeReads==1,"ordinary route unchanged");
  printf("checks=%d failures=%d\n",checks,failures);return failures?1:0;
}}
'''
with tempfile.TemporaryDirectory(prefix='rdc-native-relative-test-') as td:
    f=Path(td)/'test.m';exe=Path(td)/'test'
    f.write_text(prefix+method+suffix)
    c=subprocess.run(['xcrun','clang','-fobjc-arc','-Wall','-Werror',
                      '-framework','Foundation','-framework','CoreGraphics',
                      str(f),'-o',str(exe)],capture_output=True,text=True,timeout=30)
    if c.returncode:
        print(c.stdout+c.stderr);raise SystemExit(c.returncode)
    c=subprocess.run([str(exe)],capture_output=True,text=True,timeout=10)
    print(c.stdout+c.stderr);raise SystemExit(c.returncode)
