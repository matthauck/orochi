import Foundation
import Testing
@testable import OrochiKit

@Suite struct DeepLinkTests {
    @Test func taskRoute() {
        #expect(DeepLink.parse("orochi://mac/#/task/01J8ZABC") == .profile(name: "mac", route: "#/task/01J8ZABC"))
    }

    @Test func prRoute() {
        #expect(DeepLink.parse("orochi://mac/#/pr/github/acme/widgets/7")
            == .profile(name: "mac", route: "#/pr/github/acme/widgets/7"))
    }

    @Test func rootAndNoSlash() {
        #expect(DeepLink.parse("orochi://mac/") == .profile(name: "mac", route: nil))
        #expect(DeepLink.parse("orochi://mac") == .profile(name: "mac", route: nil))
        #expect(DeepLink.parse("orochi://my_host-2/#/inbox") == .profile(name: "my_host-2", route: "#/inbox"))
    }

    @Test func noHostOpensApp() {
        #expect(DeepLink.parse("orochi://") == .openApp)
        #expect(DeepLink.parse("orochi:///") == .openApp)
    }

    @Test func otherSchemeIsNotALink() {
        #expect(DeepLink.parse("https://mac/#/inbox") == nil)
        #expect(DeepLink.parse("orochix://mac/") == nil)
    }

    @Test func unsafeRoutesFallBackToRoot() {
        for r in ["#/x');alert(1)//", "#/a b", "#/a\"b", "#task/1", "#", "#/a;b", "#/<script>", "#/é"] {
            #expect(DeepLink.parse("orochi://mac/" + r) == .profile(name: "mac", route: nil), "\(r)")
        }
    }

    @Test func percentEscapesAreAllowed() {
        #expect(DeepLink.parse("orochi://mac/#/search/a%20b") == .profile(name: "mac", route: "#/search/a%20b"))
    }

    @Test func openForm() {
        #expect(DeepLink.parse("orochi://open?profile=mac&route=%23%2Ftask%2F01J")
            == .profile(name: "mac", route: "#/task/01J"))
        #expect(DeepLink.parse("orochi://open?profile=mac") == .profile(name: "mac", route: nil))
        #expect(DeepLink.parse("orochi://open?profile=mac&route=%23%2Fx%27)") == .profile(name: "mac", route: nil))
        #expect(DeepLink.parse("orochi://open") == .openApp)
    }

    @Test func query() {
        #expect(DeepLink.parse("orochi://mac/?x=1#/inbox") == .profile(name: "mac", route: "#/inbox"))
    }
}
