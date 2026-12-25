// The app sim_e2e.rs installs on an iPhone. It says what reaches it: taps, shakes, pushes,
// its place, the text size and what it may use.
#import <AVFoundation/AVFoundation.h>
#import <Contacts/Contacts.h>
#import <CoreLocation/CoreLocation.h>
#import <EventKit/EventKit.h>
#import <Photos/Photos.h>
#import <UIKit/UIKit.h>
#import <UserNotifications/UserNotifications.h>

@interface Screen : UIViewController <CLLocationManagerDelegate, UNUserNotificationCenterDelegate>
@end

// "yes", "no", or "asks" for one the person has not settled yet. The systems' own numbers
// agree on the first three; what is above them is some kind of yes.
static NSString *settled(NSInteger status) {
    return status == 0 ? @"asks" : status <= 2 && status > 0 ? @"no" : @"yes";
}

@implementation Screen {
    UILabel *_said, *_place, *_size, *_may, *_told;
    CLLocationManager *_places;
}

- (UILabel *)label:(NSString *)text {
    UILabel *label = [UILabel new];
    label.text = text;
    label.numberOfLines = 0;
    return label;
}

- (void)viewDidLoad {
    [super viewDidLoad];
    self.view.backgroundColor = UIColor.systemBackgroundColor;
    _said = [self label:@"Ready"];
    _place = [self label:@"Nowhere"];
    _size = [self label:@""];
    _may = [self label:@""];
    _told = [self label:@"Tell"];
    UIButton *greet = [UIButton buttonWithType:UIButtonTypeSystem];
    [greet setTitle:@"Greet" forState:UIControlStateNormal];
    [greet addTarget:self action:@selector(greet) forControlEvents:UIControlEventTouchUpInside];
    UIStackView *stack = [[UIStackView alloc] initWithArrangedSubviews:@[
        _said, greet, _place, _size, _may, _told
    ]];
    stack.axis = UILayoutConstraintAxisVertical;
    stack.spacing = 20;
    stack.alignment = UIStackViewAlignmentLeading;
    stack.translatesAutoresizingMaskIntoConstraints = NO;
    [self.view addSubview:stack];
    // Off centre, so a tap that ignores how the phone is turned misses it.
    UILayoutGuide *safe = self.view.safeAreaLayoutGuide;
    [NSLayoutConstraint activateConstraints:@[
        [stack.topAnchor constraintEqualToAnchor:safe.topAnchor constant:20],
        [stack.leadingAnchor constraintEqualToAnchor:safe.leadingAnchor constant:20],
        [stack.widthAnchor constraintLessThanOrEqualToConstant:250],
    ]];
    // In a corner of its own, red to its edges: a picture of it shows whether it was cut out
    // in the right place, however the phone is turned.
    UIView *red = [UIView new];
    red.backgroundColor = [UIColor colorWithRed:1 green:0 blue:0 alpha:1];
    red.isAccessibilityElement = YES;
    red.accessibilityLabel = @"Red square";
    red.accessibilityIdentifier = @"red";
    red.accessibilityValue = @"full";
    red.translatesAutoresizingMaskIntoConstraints = NO;
    [self.view addSubview:red];
    [NSLayoutConstraint activateConstraints:@[
        [red.bottomAnchor constraintEqualToAnchor:safe.bottomAnchor constant:-20],
        [red.trailingAnchor constraintEqualToAnchor:safe.trailingAnchor constant:-20],
        [red.widthAnchor constraintEqualToConstant:80],
        [red.heightAnchor constraintEqualToConstant:40],
    ]];
    // In the other corner, what tells how long a touch takes to show: it changes colour as a
    // finger comes down, and at no other time.
    UIControl *pad = [UIControl new];
    pad.backgroundColor = UIColor.blueColor;
    pad.isAccessibilityElement = YES;
    pad.accessibilityLabel = @"Pad";
    [pad addTarget:self action:@selector(recolour:) forControlEvents:UIControlEventTouchDown];
    pad.translatesAutoresizingMaskIntoConstraints = NO;
    [self.view addSubview:pad];
    [NSLayoutConstraint activateConstraints:@[
        [pad.bottomAnchor constraintEqualToAnchor:safe.bottomAnchor constant:-20],
        [pad.leadingAnchor constraintEqualToAnchor:safe.leadingAnchor constant:20],
        [pad.widthAnchor constraintEqualToConstant:120],
        [pad.heightAnchor constraintEqualToConstant:80],
    ]];
    _places = [CLLocationManager new];
    _places.delegate = self;
    UNUserNotificationCenter.currentNotificationCenter.delegate = self;
    NSNotificationCenter *center = NSNotificationCenter.defaultCenter;
    for (NSNotificationName name in
         @[ UIApplicationDidBecomeActiveNotification, UIContentSizeCategoryDidChangeNotification ])
        [center addObserver:self selector:@selector(look) name:name object:nil];
    [self look];
}

- (void)look {
    _size.text = [@"Text " stringByAppendingString:UIApplication.sharedApplication
                                                       .preferredContentSizeCategory];
    NSArray *may = @[
        @"camera", settled([AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeVideo]),
        @"microphone", settled([AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeAudio]),
        @"photos",
        settled([PHPhotoLibrary authorizationStatusForAccessLevel:PHAccessLevelReadWrite]),
        @"contacts", settled([CNContactStore authorizationStatusForEntityType:CNEntityTypeContacts]),
        @"calendar", settled([EKEventStore authorizationStatusForEntityType:EKEntityTypeEvent]),
        @"location", settled(_places.authorizationStatus)
    ];
    _may.text = [@"May: " stringByAppendingString:[may componentsJoinedByString:@" "]];
    [UNUserNotificationCenter.currentNotificationCenter
        getNotificationSettingsWithCompletionHandler:^(UNNotificationSettings *settings) {
          NSInteger status = settings.authorizationStatus;
          dispatch_async(dispatch_get_main_queue(), ^{
            self->_told.text = [@"Tell: " stringByAppendingString:status == 0   ? @"asks"
                                                                  : status == 1 ? @"no"
                                                                                : @"yes"];
          });
        }];
}

- (void)locationManagerDidChangeAuthorization:(CLLocationManager *)places {
    [self look];
    if (places.authorizationStatus > kCLAuthorizationStatusDenied) [places startUpdatingLocation];
}

- (void)locationManager:(CLLocationManager *)places
     didUpdateLocations:(NSArray<CLLocation *> *)seen {
    CLLocationCoordinate2D at = seen.lastObject.coordinate;
    _place.text = [NSString stringWithFormat:@"At %.3f %.3f", at.latitude, at.longitude];
}

- (void)locationManager:(CLLocationManager *)places didFailWithError:(NSError *)error {
    _place.text = @"Nowhere";
}

- (void)userNotificationCenter:(UNUserNotificationCenter *)center
       willPresentNotification:(UNNotification *)notification
         withCompletionHandler:(void (^)(UNNotificationPresentationOptions))done {
    _said.text = [@"Told " stringByAppendingString:notification.request.content.body];
    done(UNNotificationPresentationOptionNone);
}

- (BOOL)canBecomeFirstResponder {
    return YES;
}

- (void)viewDidAppear:(BOOL)animated {
    [super viewDidAppear:animated];
    [self becomeFirstResponder];
}

- (void)motionEnded:(UIEventSubtype)motion withEvent:(UIEvent *)event {
    if (motion == UIEventSubtypeMotionShake) _said.text = @"Shaken";
}

- (void)recolour:(UIControl *)pad {
    UIColor *blue = UIColor.blueColor;
    pad.backgroundColor = [pad.backgroundColor isEqual:blue] ? UIColor.greenColor : blue;
    // How many touches reached it, for when one does not show.
    pad.accessibilityValue = @(pad.accessibilityValue.integerValue + 1).stringValue;
}

- (void)greet {
    _said.text = @"Greeted";
}

@end

@interface Scene : UIResponder <UIWindowSceneDelegate>
@property(nonatomic, strong) UIWindow *window;
@end

@implementation Scene

- (void)scene:(UIScene *)scene
    willConnectToSession:(UISceneSession *)session
                 options:(UISceneConnectionOptions *)options {
    self.window = [[UIWindow alloc] initWithWindowScene:(UIWindowScene *)scene];
    self.window.rootViewController = [Screen new];
    [self.window makeKeyAndVisible];
}

@end

@interface App : UIResponder <UIApplicationDelegate>
@end

@implementation App
@end

int main(int argc, char *argv[]) {
    @autoreleasepool {
        return UIApplicationMain(argc, argv, nil, NSStringFromClass(App.class));
    }
}
