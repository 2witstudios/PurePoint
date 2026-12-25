// The app sim_e2e.rs installs on an iPhone: a button that says it was tapped.
#import <UIKit/UIKit.h>

@interface Screen : UIViewController
@end

@implementation Screen {
    UILabel *_said;
}

- (void)viewDidLoad {
    [super viewDidLoad];
    self.view.backgroundColor = UIColor.systemBackgroundColor;
    _said = [UILabel new];
    _said.text = @"Ready";
    UIButton *greet = [UIButton buttonWithType:UIButtonTypeSystem];
    [greet setTitle:@"Greet" forState:UIControlStateNormal];
    [greet addTarget:self action:@selector(greet) forControlEvents:UIControlEventTouchUpInside];
    UIStackView *stack = [[UIStackView alloc] initWithArrangedSubviews:@[ _said, greet ]];
    stack.axis = UILayoutConstraintAxisVertical;
    stack.spacing = 40;
    stack.translatesAutoresizingMaskIntoConstraints = NO;
    [self.view addSubview:stack];
    // Off centre, so a tap that ignores how the phone is turned misses it.
    UILayoutGuide *safe = self.view.safeAreaLayoutGuide;
    [NSLayoutConstraint activateConstraints:@[
        [stack.topAnchor constraintEqualToAnchor:safe.topAnchor constant:20],
        [stack.leadingAnchor constraintEqualToAnchor:safe.leadingAnchor constant:20],
    ]];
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
