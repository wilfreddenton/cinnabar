// One UIKit responder overlays the active game field. The game owns its frame and value.
// UIKit owns marked text, selection gestures and the edit menu while the field is active.
#import <UIKit/UIKit.h>
#import <CoreText/CoreText.h>
#include <stdbool.h>

@interface CinnabarTextField : UITextField <UITextFieldDelegate>
@property(nonatomic) BOOL changed;
@property(nonatomic) BOOL submitted;
@property(nonatomic) BOOL digitsOnly;
@property(nonatomic, strong) UIEditMenuInteraction *initialMenu;
@end

@implementation CinnabarTextField
- (void)textChanged { self.changed = YES; }
- (void)textFieldDidChangeSelection:(UITextField *)field { self.changed = YES; }
- (BOOL)textFieldShouldReturn:(UITextField *)field {
    if (!self.markedTextRange) self.submitted = YES;
    return NO;
}
- (BOOL)textField:(UITextField *)field shouldChangeCharactersInRange:(NSRange)range replacementString:(NSString *)value {
    if (self.digitsOnly && [value rangeOfCharacterFromSet:
        [NSCharacterSet characterSetWithCharactersInString:@"0123456789"].invertedSet].location != NSNotFound) return NO;
    return [value rangeOfCharacterFromSet:NSCharacterSet.controlCharacterSet].location == NSNotFound;
}
@end

static CinnabarTextField *editor;

// Read the same bundled TrueType outlines used for the game's font carriers.
static UIFont *gameFont(bool menuFont, CGFloat size) {
    static NSString *names[2];
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        NSArray *files = @[@"CinnanglesSans", @"CinnanglesSeven"];
        for (NSUInteger i = 0; i < files.count; ++i) {
            NSURL *url = [NSBundle.mainBundle URLForResource:files[i] withExtension:@"ttf" subdirectory:@"local/fonts"];
            if (!url) continue;
            CTFontManagerRegisterFontsForURL((__bridge CFURLRef)url, kCTFontManagerScopeProcess, NULL);
            NSArray *descriptors = CFBridgingRelease(CTFontManagerCreateFontDescriptorsFromURL((__bridge CFURLRef)url));
            if (descriptors.count)
                names[i] = CFBridgingRelease(CTFontDescriptorCopyAttribute((__bridge CTFontDescriptorRef)descriptors.firstObject, kCTFontNameAttribute));
        }
    });
    NSString *name = names[menuFont ? 1 : 0];
    return (name ? [UIFont fontWithName:name size:size] : nil) ?: [UIFont systemFontOfSize:size];
}

void cinnabar_end_edit(void) {
    [editor resignFirstResponder];
    [editor removeFromSuperview];
    editor = nil;
}

void cinnabar_layout_edit(UIView *view, double x, double y, double w, double h,
                          double fontSize, double kern, bool menuFont, bool digits, bool chat) {
    if (editor.superview != view) {
        cinnabar_end_edit();
        editor = [[CinnabarTextField alloc] init];
        editor.delegate = editor;
        editor.borderStyle = UITextBorderStyleNone;
        editor.backgroundColor = UIColor.clearColor;
        editor.textColor = UIColor.whiteColor;
        editor.autocorrectionType = UITextAutocorrectionTypeNo;
        editor.autocapitalizationType = UITextAutocapitalizationTypeNone;
        editor.smartQuotesType = UITextSmartQuotesTypeNo;
        editor.smartDashesType = UITextSmartDashesTypeNo;
        editor.smartInsertDeleteType = UITextSmartInsertDeleteTypeNo;
        editor.digitsOnly = digits;
        editor.keyboardType = digits ? UIKeyboardTypeNumbersAndPunctuation : UIKeyboardTypeDefault;
        editor.returnKeyType = chat ? UIReturnKeySend : UIReturnKeyDone;
        [editor addTarget:editor action:@selector(textChanged) forControlEvents:UIControlEventEditingChanged];
        [view addSubview:editor];
    }
    CGSize size = view.bounds.size;
    editor.frame = CGRectMake(x * size.width, y * size.height, w * size.width, h * size.height);
    UIFont *font = gameFont(menuFont, fontSize * size.height);
    editor.defaultTextAttributes = @{NSFontAttributeName:font, NSForegroundColorAttributeName:UIColor.whiteColor,
                                     NSKernAttributeName:@(kern * size.width)};
    if (!editor.isFirstResponder) [editor becomeFirstResponder];
}

void cinnabar_set_edit(NSString *text, uintptr_t start, uintptr_t end) {
    editor.text = text;
    UITextPosition *a = [editor positionFromPosition:editor.beginningOfDocument offset:start];
    UITextPosition *b = [editor positionFromPosition:editor.beginningOfDocument offset:end];
    if (a && b) editor.selectedTextRange = [editor textRangeFromPosition:a toPosition:b];
    editor.changed = NO;
}

// Subsequent presses go directly to the UITextField's built-in recognizers.
void cinnabar_present_edit_menu(double x, double y) {
    UIView *host = editor.superview;
    if (!host) return;
    CGPoint p = [editor convertPoint:CGPointMake(x * host.bounds.size.width, y * host.bounds.size.height) fromView:host];
    UITextPosition *pos = [editor closestPositionToPoint:p];
    if (pos) {
        UITextRange *word = [editor.tokenizer rangeEnclosingPosition:pos withGranularity:UITextGranularityWord inDirection:UITextStorageDirectionForward];
        editor.selectedTextRange = word ?: [editor textRangeFromPosition:pos toPosition:pos];
    }
    if (!editor.initialMenu) {
        editor.initialMenu = [[UIEditMenuInteraction alloc] initWithDelegate:nil];
        [editor addInteraction:editor.initialMenu];
    }
    [editor.initialMenu presentEditMenuWithConfiguration:[UIEditMenuConfiguration configurationWithIdentifier:nil sourcePoint:p]];
}

// The native selection is in UTF-16. Return byte offsets into the same text snapshot.
void *cinnabar_read_edit(uintptr_t *start, uintptr_t *end, bool *submitted) {
    if (!editor || editor.markedTextRange || (!editor.changed && !editor.submitted)) return NULL;
    NSString *text = editor.text ?: @"";
    NSRange r = NSMakeRange(text.length, 0);
    UITextRange *selection = editor.selectedTextRange;
    if (selection) {
        NSInteger a = [editor offsetFromPosition:editor.beginningOfDocument toPosition:selection.start];
        NSInteger b = [editor offsetFromPosition:editor.beginningOfDocument toPosition:selection.end];
        if (a >= 0 && b >= a && (NSUInteger)b <= text.length) r = NSMakeRange(a, b-a);
    }
    *start = [[text substringToIndex:r.location] lengthOfBytesUsingEncoding:NSUTF8StringEncoding];
    *end = [[text substringToIndex:NSMaxRange(r)] lengthOfBytesUsingEncoding:NSUTF8StringEncoding];
    *submitted = editor.submitted;
    editor.changed = NO;
    editor.submitted = NO;
    return (__bridge_retained void *)text;
}

// Fraction of the render view covered by its window's docked system keyboard.
double cinnabar_keyboard_overlap(UIView *view) {
    if (!view.window || CGRectGetHeight(view.bounds) <= 0) return 0;
    UIKeyboardLayoutGuide *guide = view.keyboardLayoutGuide;
    if (guide.usesBottomSafeArea) guide.usesBottomSafeArea = NO;
    CGRect overlap = CGRectIntersection(view.bounds, guide.layoutFrame);
    if (CGRectIsEmpty(overlap) || CGRectGetMaxY(overlap) < CGRectGetMaxY(view.bounds) - 1) return 0;
    // UIKit can retain the home-indicator strip in the guide after the keyboard hides.
    CGFloat height = CGRectGetHeight(overlap);
    if (height <= view.safeAreaInsets.bottom + 1) return 0;
    return height / CGRectGetHeight(view.bounds);
}
