"""Compile the actual WDA geometry methods against deterministic boundary objects.

The test models native frame reads, not physical-device timings. Each contact
and final validation must independently obtain its own actual frame/snapshot.
"""
import ast
from pathlib import Path
import subprocess
import sys
import tempfile

root=Path(sys.argv[1])/'WebDriverAgentLib'
synth=(root/'Utilities/FBW3CActionsSynthesizer.m').read_text()
math=(root/'Utilities/FBMathUtils.m').read_text()
attrs=(root/'Categories/XCUIElement+FBWebDriverAttributes.m').read_text()

# Reuse the earlier controlled boundary definitions, not its benchmark results.
fixture=ast.parse(Path(__file__).with_name('native_origin_resolution_check.py').read_text())
parts={n.targets[0].id:ast.literal_eval(n.value) for n in fixture.body
       if isinstance(n,ast.Assign) and isinstance(n.targets[0],ast.Name)
       and n.targets[0].id in ('PREFIX','MIDDLE','SUFFIX')}
def once(text,old,new):
    assert text.count(old)==1,old
    return text.replace(old,new)

prefix=parts['PREFIX']
prefix=once(prefix,'@property BOOL rdcStableRecordGeometryEnabled;',
            '@property BOOL rdcStableRecordGeometryEnabled;\n@property BOOL rdcSingleFrameSampleEnabled;')
# Model actual WDA wdFrame forwarding, rather than an unrelated fixture rect.
old='- (CGRect)wdFrame {self.reportedReads+=1;return self.fixtureReportedFrame;}'
a=attrs.index('- (CGRect)wdFrame\n')
b=attrs.index('- (CGRect)wdNativeFrame',a)
real=attrs[a:b]
real=once(real,'{\n','{\n  self.reportedReads+=1;\n')
prefix=once(prefix,old,real)
macro='#define BROKEN_RECT CGRectMake(-1, -1, 0, 0)\n'
helper=''
if 'CGRect FBReportedFrameForNativeFrame(' in attrs:
    a=attrs.index('CGRect FBReportedFrameForNativeFrame(')
    b=attrs.index('\n@implementation',a)
    helper=attrs[a:b]+'\n'
prefix=once(prefix,'@implementation XCUIElement\n',
            macro+helper+'@implementation XCUIElement\n')
# Replace both earlier synthetic math implementations with the exact source.
a=prefix.index('static __attribute__((unused)) XCUICoordinate *FBCoordinateWithAnchorOffsetCapturingFrame(')
b=prefix.index('\n#define FB_ACTION_ITEM_KEY_ORIGIN',a)
prefix=prefix[:a]+prefix[b:]
a=prefix.index('static XCUICoordinate *FBCoordinateWithAnchorOffset(')
b=prefix.index('\n@interface NSValue (CGPointFixture)',a)
mstart=math.index('static XCUICoordinate *FBCoordinateWithAnchorOffsetImpl(')
mend=math.index('\n#endif',mstart)
prefix=prefix[:a]+math[mstart:mend]+'\n'+prefix[b:]

a=synth.index('static BOOL FBRDCStableRecordError(')
b=synth.index('static BOOL FBRDCStableInteger(',a)
c=synth.index('@interface FBRDCStableRecordGeometry')
d=synth.index('@interface FBW3CGestureItem',c)
ha=synth.index('- (nullable XCUICoordinate *)hitpointWithElement:')
hb=synth.index('\n@end',ha)
pa=synth.index('- (nullable XCUICoordinate *)positionWithError:',synth.index('@implementation FBPointerMoveItem'))
pb=synth.index('\n+ (NSString *)actionName',pa)
body=parts['MIDDLE'].replace('__HITPOINT__',synth[ha:hb]).replace('__POSITION__',synth[pa:pb])
helpers=parts['SUFFIX'].split('int main(void)')[0]
tests=r'''
int main(void) { @autoreleasepool {
 FBConfiguration *cfg=FBConfiguration.sharedInstance;
 cfg.rdcStableRecordGeometryEnabled=YES;
 cfg.rdcReuseValidatedElementOriginEnabled=NO;
 CGVector legacyPoints[2];
 for (int pass=0;pass<2;pass++) {
  cfg.rdcSingleFrameSampleEnabled=(pass==1);
  NSError *error=nil;
  XCUIElement *e=element();
  e.fixtureNativeFrame=CGRectMake(0.2,0.8,999.1,798.4);
  e.fixtureSnapshot.frame=CGRectMake(2,3,1002,800);
  FBRDCStableRecordGeometry *g=geometry();
  XCUICoordinate *first=[move(e,g,-300,-160) positionWithError:&error];
  XCUICoordinate *second=[move(e,g,300,80) positionWithError:&error];
  CHECK(first!=nil && second!=nil,"two independently resolved coordinates");
  CGVector actual[2]={first.normalized,second.normalized};
  if(!pass){legacyPoints[0]=actual[0];legacyPoints[1]=actual[1];}
  else {
   CHECK(legacyPoints[0].dx==actual[0].dx && legacyPoints[0].dy==actual[0].dy,"first native normalization identical");
   CHECK(legacyPoints[1].dx==actual[1].dx && legacyPoints[1].dy==actual[1].dy,"second native normalization identical");
  }
  CHECK(e.existsReads==2,"independent element existence preserved");
  CHECK(e.snapshotReads==2,"two independent snapshot identity samples");
  CHECK(e.nativeReads==(pass?2:4),"one native frame sample per contact only when enabled");
  CHECK(e.reportedReads==(pass?0:2),"exact conversion avoids duplicate native getter");
  CHECK([g validateBeforeSubmissionForApplication:app() error:&error],"final validation accepts stable frames");
  CHECK(e.nativeReads==(pass?3:6),"final independent native sample remains");
  CHECK(e.snapshotReads==3,"final independent snapshot identity remains");
  printf("variant=%s native_frame_queries=%lu snapshot_queries=%lu exists_queries=%lu\n",
    pass?"candidate":"baseline",(unsigned long)e.nativeReads,
    (unsigned long)e.snapshotReads,(unsigned long)e.existsReads);
 }
 cfg.rdcSingleFrameSampleEnabled=YES;
 {
  NSError *error=nil;XCUIElement *e=element();FBRDCStableRecordGeometry *g=geometry();
  CHECK([move(e,g,0,0) positionWithError:&error]!=nil,"first contact accepted");
  e.fixtureNativeFrame=CGRectMake(0.2,0,1000,800);
  CHECK([move(e,g,0,0) positionWithError:&error]==nil,"changed second-contact frame rejected");
  e.fixtureNativeFrame=CGRectMake(0,0,1000,800);
  CHECK(![g validateBeforeSubmissionForApplication:app() error:&error],"partial record remains rejected");
 }
 {
  NSError *error=nil;XCUIElement *e=element();FBRDCStableRecordGeometry *g=geometry();
  CHECK([move(e,g,0,0) positionWithError:&error]!=nil,"first identity admitted");
  e.fixtureSnapshot.uid=@"different";
  CHECK([move(e,g,0,0) positionWithError:&error]==nil,"second contact replacement UID rejected");
 }
 {
  NSError *error=nil;XCUIElement *e=element();FBRDCStableRecordGeometry *g=geometry();
  CHECK([move(e,g,0,0) positionWithError:&error]!=nil && [move(e,g,1,1) positionWithError:&error]!=nil,"two contacts admitted");
  e.fixtureNativeFrame=CGRectMake(1,0,1000,800);
  CHECK(![g validateBeforeSubmissionForApplication:app() error:&error],"final native geometry change refused");
  e.fixtureNativeFrame=CGRectMake(0,0,1000,800);
  e.fixtureSnapshot.frame=CGRectMake(1,0,1000,800);
  CHECK(![g validateBeforeSubmissionForApplication:app() error:&error],"final snapshot geometry change refused");
 }
 {
  NSError *error=nil;XCUIElement *e=element();FBRDCStableRecordGeometry *g=geometry();
  CHECK([move(e,g,0,0) positionWithError:&error]!=nil && [move(e,g,1,1) positionWithError:&error]!=nil,"settings test has complete record");
  cfg.rdcSingleFrameSampleEnabled=NO;
  CHECK(![g validateBeforeSubmissionForApplication:app() error:&error],"mid-record setting change refused");
  cfg.rdcSingleFrameSampleEnabled=YES;
 }
 {
  NSError *error=nil;XCUIElement *e=element();FBRDCStableRecordGeometry *g=geometry();
  CHECK([move(e,g,0,0) positionWithError:&error]!=nil,"fresh contact before native failure");
  e.fixtureThrow=YES;BOOL raised=NO;
  @try{(void)[move(e,g,0,0) positionWithError:&error];}
  @catch(NSException *exception){raised=YES;}
  CHECK(raised,"native exception propagated");
  e.fixtureThrow=NO;
  CHECK(![g validateBeforeSubmissionForApplication:app() error:&error],"native exception cannot complete record");
 }
 {
  NSError *error=nil;XCUIElement *e=element();FBRDCStableRecordGeometry *g=geometry();
  e.fixtureNativeFrame=CGRectMake(0,0,INFINITY,800);
  CHECK([move(e,g,0,0) positionWithError:&error]==nil,"nonfinite native frame refused");
 }
 printf("checks=%d failures=%d\n",checks,failures);
 return failures?1:0;
}}
'''
with tempfile.TemporaryDirectory(prefix='rdc-single-frame-check-') as temp:
    f=Path(temp)/'test.m'
    f.write_text(prefix+synth[a:b]+synth[c:d]+body+helpers+tests)
    binary=Path(temp)/'test'
    run=subprocess.run(['/usr/bin/clang','-fobjc-arc','-Wall','-Werror',
                        '-framework','Foundation','-framework','CoreGraphics',
                        str(f),'-o',str(binary)],capture_output=True,text=True,timeout=30)
    if run.returncode:
        print(run.stdout+run.stderr)
        raise SystemExit(run.returncode)
    run=subprocess.run([str(binary)],capture_output=True,text=True,timeout=10)
    print(run.stdout+run.stderr)
    raise SystemExit(run.returncode)
