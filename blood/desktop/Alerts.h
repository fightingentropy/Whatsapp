#pragma once
#import <Foundation/Foundation.h>

// Main-thread only. Accumulate newly inserted inbox rows until their
// transaction succeeds. Never request OS permission during account restore.
void WAConfigureAlerts(BOOL enabled, BOOL previews, BOOL demo, BOOL requestPermission);
void WAQueueAlert(NSString *name, NSString *body, BOOL history, BOOL muted, BOOL own);
void WACommitAlerts(void);
void WADiscardAlerts(void);
void WAClearAlerts(void);
