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

    @Test func routeOfPage() {
        func r(_ s: String) -> String? { DeepLink.route(ofPage: URL(string: s)!) }
        #expect(r("http://127.0.0.1:8080/#/task/01J8ZABC") == "#/task/01J8ZABC")
        #expect(r("http://127.0.0.1:8080/#/search/a%20b") == "#/search/a%20b")
        #expect(r("http://127.0.0.1:8080/") == nil)
        #expect(r("http://127.0.0.1:8080/#") == nil)
        #expect(r("http://127.0.0.1:8080/#/") == nil)
        #expect(r("http://127.0.0.1:8080/#/a;b") == nil)
    }

    @Test func pageURLLoadsStraightOntoTheRoute() {
        let origin = URL(string: "http://127.0.0.1:8080")!
        #expect(DeepLink.pageURL(origin: origin, route: "#/task/01J8ZABC").absoluteString
            == "http://127.0.0.1:8080/#/task/01J8ZABC")
        #expect(DeepLink.pageURL(origin: origin, route: "#/search/a%20b").absoluteString
            == "http://127.0.0.1:8080/#/search/a%20b")
        #expect(DeepLink.pageURL(origin: origin, route: nil) == origin)
        #expect(DeepLink.pageURL(origin: origin, route: "#/x');alert(1)//") == origin)
        let page = DeepLink.pageURL(origin: origin, route: "#/pr/github/acme/w/7")
        #expect(DeepLink.route(ofPage: page) == "#/pr/github/acme/w/7")
    }
}
