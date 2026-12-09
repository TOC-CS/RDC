/*
 * Read-only capability admission for Apple's USB screen-capture transport.
 * No capture session, frame access, permission request, pairing, setting
 * mutation, or input authority is created by this executable.
 */
#import <Foundation/Foundation.h>
#import <AVFoundation/AVFoundation.h>
#import <CoreMediaIO/CMIOHardware.h>
#import <IOKit/audio/IOAudioTypes.h>

static BOOL RDCBoolean(id value) {
    return value && CFGetTypeID((__bridge CFTypeRef)value) == CFBooleanGetTypeID();
}
static BOOL RDCTrue(id value) {
    return RDCBoolean(value) && [value boolValue];
}
static BOOL RDCFalse(id value) {
    return RDCBoolean(value) && ![value boolValue];
}

static NSDictionary *RDCEvaluate(id evidence) {
    NSMutableDictionary *result = [@{
        @"status": @"malformed_evidence",
        @"exact_source_match": @NO,
        @"capture_transport_candidate": @NO,
        @"capture_started": @NO,
        @"input_authority": @NO
    } mutableCopy];
    NSSet *keys = [NSSet setWithArray:@[@"expected_uid", @"matched_uid",
        @"screen_devices_allowed", @"wireless_devices_allowed", @"connected",
        @"usb", @"muxed", @"video", @"camera_authorization"]];
    if (![evidence isKindOfClass:NSDictionary.class] ||
        ![[NSSet setWithArray:[evidence allKeys]] isEqualToSet:keys]) return result;
    NSDictionary *e = evidence;
    NSString *expected = e[@"expected_uid"];
    if (![expected isKindOfClass:NSString.class] || expected.length == 0 ||
        expected.length > 256) return result;
    if (!RDCTrue(e[@"screen_devices_allowed"]) ||
        !RDCFalse(e[@"wireless_devices_allowed"])) {
        result[@"status"] = @"discovery_policy_unavailable";
        return result;
    }
    NSString *matched = e[@"matched_uid"];
    if (![matched isKindOfClass:NSString.class] || ![matched isEqualToString:expected]) {
        result[@"status"] = @"exact_source_unavailable";
        return result;
    }
    result[@"exact_source_match"] = @YES;
    if (!RDCTrue(e[@"connected"]) || !RDCTrue(e[@"usb"]) ||
        !RDCTrue(e[@"muxed"]) || !RDCTrue(e[@"video"])) {
        result[@"status"] = @"unsupported_capture_source";
        return result;
    }
    if (![e[@"camera_authorization"] isEqual:@"authorized"]) {
        result[@"status"] = @"capture_permission_required";
        return result;
    }
    // An eligible transport still needs a verified, dedicated app scope.
    // Device identity alone does not certify that any video frame is safe.
    result[@"status"] = @"eligible_for_separate_scope_qualification";
    result[@"capture_transport_candidate"] = @YES;
    return result;
}

static id RDCReadDiscoveryFlag(CMIOObjectPropertySelector selector) {
    CMIOObjectPropertyAddress address = {
        selector, kCMIOObjectPropertyScopeGlobal, kCMIOObjectPropertyElementMain
    };
    UInt32 value = 0, size = 0;
    if (!CMIOObjectHasProperty(kCMIOObjectSystemObject, &address) ||
        CMIOObjectGetPropertyData(kCMIOObjectSystemObject, &address,
                                 0, NULL, sizeof(value), &size, &value) != noErr ||
        size != sizeof(value) || value > 1) return NSNull.null;
    return value == 1 ? @YES : @NO;
}

static NSString *RDCCameraAuthorization(void) {
    switch ([AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeVideo]) {
        case AVAuthorizationStatusAuthorized: return @"authorized";
        case AVAuthorizationStatusDenied: return @"denied";
        case AVAuthorizationStatusRestricted: return @"restricted";
        case AVAuthorizationStatusNotDetermined: return @"not_determined";
        default: return @"unknown";
    }
}

static NSDictionary *RDCInspect(NSString *uid) {
    id wired = RDCReadDiscoveryFlag(kCMIOHardwarePropertyAllowScreenCaptureDevices);
    id wireless = RDCReadDiscoveryFlag(kCMIOHardwarePropertyAllowWirelessScreenCaptureDevices);
    AVCaptureDevice *device = nil;
    // Do not change discovery settings or enumerate fallback cameras.
    if (RDCTrue(wired) && RDCFalse(wireless)) {
        device = [AVCaptureDevice deviceWithUniqueID:uid];
    }
    NSDictionary *evidence = @{
        @"expected_uid": uid,
        @"matched_uid": device.uniqueID ?: (id)NSNull.null,
        @"screen_devices_allowed": wired,
        @"wireless_devices_allowed": wireless,
        @"connected": @(device != nil && device.isConnected),
        @"usb": @(device != nil && device.transportType == kIOAudioDeviceTransportTypeUSB),
        @"muxed": @(device != nil && [device hasMediaType:AVMediaTypeMuxed]),
        @"video": @(device != nil && [device hasMediaType:AVMediaTypeVideo]),
        @"camera_authorization": RDCCameraAuthorization()
    };
    NSMutableDictionary *result = [RDCEvaluate(evidence) mutableCopy];
    // Report only non-identifying capability metadata.
    for (NSString *key in @[@"screen_devices_allowed", @"wireless_devices_allowed",
                            @"connected", @"usb", @"muxed", @"video", @"camera_authorization"]) {
        result[key] = evidence[key];
    }
    return result;
}

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        NSDictionary *result;
        if (argc == 2 && strcmp(argv[1], "--fixture-evaluate") == 0) {
            NSData *input = [NSFileHandle.fileHandleWithStandardInput readDataToEndOfFile];
            id evidence = input.length <= 16384
                ? [NSJSONSerialization JSONObjectWithData:input options:0 error:NULL] : nil;
            result = RDCEvaluate(evidence);
        } else if (argc == 3 && strcmp(argv[1], "--inspect") == 0) {
            NSString *uid = [NSString stringWithUTF8String:argv[2]];
            if (uid.length == 0 || uid.length > 256) return 2;
            result = RDCInspect(uid);
        } else {
            return 2;
        }
        NSData *output = [NSJSONSerialization dataWithJSONObject:result options:0 error:NULL];
        if (output == nil) return 3;
        [NSFileHandle.fileHandleWithStandardOutput writeData:output];
        [NSFileHandle.fileHandleWithStandardOutput writeData:[@"\n" dataUsingEncoding:NSUTF8StringEncoding]];
    }
    return 0;
}
