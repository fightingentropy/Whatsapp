#pragma once
#import <Foundation/Foundation.h>

// 255 supplies a desktop plan, 254 selects Blood's agent. Otherwise exit.
uint32_t WALaunch(NSArray<NSString *> *arguments, NSData **plan);
