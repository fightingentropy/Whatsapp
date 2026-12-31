// Check a synthetic image after the full UI, GPU and screenshot path.
// No real account data is present. The decoded bytes are never printed.
#import <Vision/Vision.h>
#import <Foundation/Foundation.h>

int main(int argc,char **argv){
    @autoreleasepool{
        if(argc!=2)return 64;
        NSURL *url=[NSURL fileURLWithPath:[NSString stringWithUTF8String:argv[1]]];
        VNImageRequestHandler *handler=[[VNImageRequestHandler alloc] initWithURL:url options:@{}];
        VNDetectBarcodesRequest *request=[VNDetectBarcodesRequest new];
        request.symbologies=@[VNBarcodeSymbologyQR];
        if(![handler performRequests:@[request] error:NULL])return 2;
        NSString *expected=[@"offline-test-" stringByPaddingToLength:240 withString:@"sample" startingAtIndex:0];
        for(VNBarcodeObservation *v in request.results){
            if([v.payloadStringValue isEqualToString:expected])return 0;
        }
        return 1;
    }
}
