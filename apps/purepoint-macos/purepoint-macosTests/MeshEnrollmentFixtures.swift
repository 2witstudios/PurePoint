import CryptoKit
import Foundation
@testable import PurePoint

/// Test certificates for the device's enrolment checks (C46), made once with OpenSSL by the mobile
/// lane: a mesh root, the computer that shows the invite, a device, and certificates that must be
/// refused. Valid from 2026-01-01 to 2126-01-01 unless named otherwise. The keys are test keys only.
nonisolated enum MeshEnrollmentFixtures {
    static let meshId = "x-2jmvharg7adea362"
    static let otherMeshId = "x-zhqczj5sngnczkut"
    static let computer = "m-nchvoqmyda2zoosi"
    static let device = "d-kzvwo7krt45yecs5"
    static let otherDevice = "d-llvpyfvlix2oh4bq"

    /// The mesh root (CA), naming its recovery key (`recoveryKey`) in a `pu://<mesh>/recovery/<spki>` URI
    /// (MESH-ISSUE.23).
    static let root = Data(base64Encoded:
        "MIICTjCCAfWgAwIBAgIUdZcKkM7qgBXzRmGje+1sf7e7oHQwCgYIKoZIzj0EAwIwLDEqMCgGA1UEAwwhUHVyZVBvaW50IG1lc2gg" +
        "eC0yam12aGFyZzdhZGVhMzYyMCAXDTI2MDEwMTAwMDAwMFoYDzIxMjYwMTAxMDAwMDAwWjAsMSowKAYDVQQDDCFQdXJlUG9pbnQg" +
        "bWVzaCB4LTJqbXZoYXJnN2FkZWEzNjIwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAAQ7BmseYEYDcTLTCdul6FnDp90xHga/Z9yt" +
        "oz26ZLjLxJFMH5Vxspvnp5nrc9RNFHeaqvoYVVvTXAR0AumqwX2Yo4HyMIHvMBIGA1UdEwEB/wQIMAYBAf8CAQAwDgYDVR0PAQH/" +
        "BAQDAgEGMB0GA1UdDgQWBBTWWb7T8hdent5vcPx8dhBUv1nmCjCBqQYDVR0RBIGhMIGehoGbcHU6Ly94LTJqbXZoYXJnN2FkZWEz" +
        "NjIvcmVjb3ZlcnkvTUZrd0V3WUhLb1pJemowQ0FRWUlLb1pJemowREFRY0RRZ0FFVFBhVm01ak5BWmtDNkUyV2hZZ1lwbDN4Njdt" +
        "UzdLRG1ESGx5M1BVMER1UDdMYXI3UUVJSlU2YmlramtHamd4NkstNFFaT2htRlEzdkxsRmFSdF9LaWcwCgYIKoZIzj0EAwIDRwAw" +
        "RAIgMrR7/yIwQezoYIiqCHs0XVVyWOaoYrnGFO82eQVnqPECIECKt+/wAhLh61J2KXsXxhjR303rLwi76raAYSLdYMBk")!
    /// Another mesh's root.
    static let otherRoot = Data(base64Encoded:
        "MIIBoDCCAUegAwIBAgIUBnzifJWkKzq8O4k8+b/c6qtvfy0wCgYIKoZIzj0EAwIwLDEqMCgGA1UEAwwhUHVyZVBvaW50IG1lc2gg" +
        "eC16aHFjemo1c25nbmN6a3V0MCAXDTI2MDEwMTAwMDAwMFoYDzIxMjYwMTAxMDAwMDAwWjAsMSowKAYDVQQDDCFQdXJlUG9pbnQg" +
        "bWVzaCB4LXpocWN6ajVzbmduY3prdXQwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAASVCaGtUHV/u0CfyoTuVYdQovpkkyQLY4Dz" +
        "22K90yiAyAvCIL3rkZa8nrd0tnT9zEjoR6xvACQL8P/kDbwMBnf9o0UwQzASBgNVHRMBAf8ECDAGAQH/AgEAMA4GA1UdDwEB/wQE" +
        "AwIBBjAdBgNVHQ4EFgQUlf0xjN70Ue5BjZCcq5uBcAVGfOYwCgYIKoZIzj0EAwIDRwAwRAIgYmTwzKdrdYFn5nZL6XlEJ7DR+wDd" +
        "AFAAb5J+fU4havsCIGUVhRd5Bmx8qZDTQYWgzmNgb//T0y8PiNOhvyKaHCV/")!
    /// The invite's computer, under the root.
    static let computerCert = Data(base64Encoded:
        "MIIB8jCCAZigAwIBAgIJAL3g3UClkZPtMAoGCCqGSM49BAMCMCwxKjAoBgNVBAMMIVB1cmVQb2ludCBtZXNoIHgtMmptdmhhcmc3" +
        "YWRlYTM2MjAgFw0yNjAxMDEwMDAwMDBaGA8yMTI2MDEwMTAwMDAwMFowHTEbMBkGA1UEAwwSbS1uY2h2b3FteWRhMnpvb3NpMFkw" +
        "EwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEjLBUuLYFularxBP8tF7W04moz/xvj4P4Mi/EYzb0B1+cIQt57CpG5N+SJxNI8ej7ok1J" +
        "MsovPNM9mm6VzpK4SqOBrzCBrDBaBgNVHREEUzBRghptLW5jaHZvcW15ZGEyem9vc2kubWVzaC5wdYYzcHU6Ly94LTJqbXZoYXJn" +
        "N2FkZWEzNjIvY29tcHV0ZXIvbS1uY2h2b3FteWRhMnpvb3NpMB0GA1UdJQQWMBQGCCsGAQUFBwMBBggrBgEFBQcDAjAOBgNVHQ8B" +
        "Af8EBAMCB4AwHwYDVR0jBBgwFoAU1lm+0/IXXp7eb3D8fHYQVL9Z5gowCgYIKoZIzj0EAwIDSAAwRQIgPJDWAW/TZrcQ7WgYIAPA" +
        "HN4GvGoKGj6OQxvMLiwX8H0CIQCUTQneYBqmdoiaixf7HKf9TIC99K7FwuOlPtu3/hNksA==")!
    /// The computer's key, expired on 2026-01-02.
    static let expiredComputer = Data(base64Encoded:
        "MIIB8DCCAZagAwIBAgIJAOjq1ELe53VJMAoGCCqGSM49BAMCMCwxKjAoBgNVBAMMIVB1cmVQb2ludCBtZXNoIHgtMmptdmhhcmc3" +
        "YWRlYTM2MjAeFw0yNTAxMDEwMDAwMDBaFw0yNjAxMDIwMDAwMDBaMB0xGzAZBgNVBAMMEm0tbmNodm9xbXlkYTJ6b29zaTBZMBMG" +
        "ByqGSM49AgEGCCqGSM49AwEHA0IABIywVLi2BbpWq8QT/LRe1tOJqM/8b4+D+DIvxGM29AdfnCELeewqRuTfkicTSPHo+6JNSTLK" +
        "LzzTPZpulc6SuEqjga8wgawwWgYDVR0RBFMwUYIabS1uY2h2b3FteWRhMnpvb3NpLm1lc2gucHWGM3B1Oi8veC0yam12aGFyZzdh" +
        "ZGVhMzYyL2NvbXB1dGVyL20tbmNodm9xbXlkYTJ6b29zaTAdBgNVHSUEFjAUBggrBgEFBQcDAQYIKwYBBQUHAwIwDgYDVR0PAQH/" +
        "BAQDAgeAMB8GA1UdIwQYMBaAFNZZvtPyF16e3m9w/Hx2EFS/WeYKMAoGCCqGSM49BAMCA0gAMEUCIGuxEfheVwk6FDHCbK0D9+fp" +
        "5OiDAf1mZTk2by1lbgluAiEAjmEQQcmgHJlnGyoQiwNGMAisCrnoucswJsYqjuBggqw=")!
    /// The computer's key, bound to another mesh's URI.
    static let wrongMeshComputer = Data(base64Encoded:
        "MIIB8TCCAZegAwIBAgIIE/5ff3ubXeowCgYIKoZIzj0EAwIwLDEqMCgGA1UEAwwhUHVyZVBvaW50IG1lc2ggeC0yam12aGFyZzdh" +
        "ZGVhMzYyMCAXDTI2MDEwMTAwMDAwMFoYDzIxMjYwMTAxMDAwMDAwWjAdMRswGQYDVQQDDBJtLW5jaHZvcW15ZGEyem9vc2kwWTAT" +
        "BgcqhkjOPQIBBggqhkjOPQMBBwNCAASMsFS4tgW6VqvEE/y0XtbTiajP/G+Pg/gyL8RjNvQHX5whC3nsKkbk35InE0jx6PuiTUky" +
        "yi880z2abpXOkrhKo4GvMIGsMFoGA1UdEQRTMFGCGm0tbmNodm9xbXlkYTJ6b29zaS5tZXNoLnB1hjNwdTovL3gtemhxY3pqNXNu" +
        "Z25jemt1dC9jb21wdXRlci9tLW5jaHZvcW15ZGEyem9vc2kwHQYDVR0lBBYwFAYIKwYBBQUHAwEGCCsGAQUFBwMCMA4GA1UdDwEB" +
        "/wQEAwIHgDAfBgNVHSMEGDAWgBTWWb7T8hdent5vcPx8dhBUv1nmCjAKBggqhkjOPQQDAgNIADBFAiBqktlD3Rg6TfJxUzc9JJnr" +
        "r+MOJ+FiejJ0nkw9Kb8MxwIhAMiNrJgQJIpI2CrW+dhoh4mMK3cmm9U5gYSshzd/J0Pi")!
    /// The computer's name and key, signed by another root.
    static let impostorComputer = Data(base64Encoded:
        "MIIB8TCCAZigAwIBAgIJAMR8dzjh0vrFMAoGCCqGSM49BAMCMCwxKjAoBgNVBAMMIVB1cmVQb2ludCBtZXNoIHgtemhxY3pqNXNu" +
        "Z25jemt1dDAgFw0yNjAxMDEwMDAwMDBaGA8yMTI2MDEwMTAwMDAwMFowHTEbMBkGA1UEAwwSbS1uY2h2b3FteWRhMnpvb3NpMFkw" +
        "EwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEjLBUuLYFularxBP8tF7W04moz/xvj4P4Mi/EYzb0B1+cIQt57CpG5N+SJxNI8ej7ok1J" +
        "MsovPNM9mm6VzpK4SqOBrzCBrDBaBgNVHREEUzBRghptLW5jaHZvcW15ZGEyem9vc2kubWVzaC5wdYYzcHU6Ly94LTJqbXZoYXJn" +
        "N2FkZWEzNjIvY29tcHV0ZXIvbS1uY2h2b3FteWRhMnpvb3NpMB0GA1UdJQQWMBQGCCsGAQUFBwMBBggrBgEFBQcDAjAOBgNVHQ8B" +
        "Af8EBAMCB4AwHwYDVR0jBBgwFoAUlf0xjN70Ue5BjZCcq5uBcAVGfOYwCgYIKoZIzj0EAwIDRwAwRAIgU9ScO/BIfsa6WPMET9Dg" +
        "jjAwxKCykLzTAVAL3zUlD3QCIFPWyGwSr9oR72w38+iRIqzQKWTL5TVmbrQR/bVe0Q9R")!
    /// The device, under the root.
    static let deviceCert = Data(base64Encoded:
        "MIIB8DCCAZagAwIBAgIJANXPE1fLsakdMAoGCCqGSM49BAMCMCwxKjAoBgNVBAMMIVB1cmVQb2ludCBtZXNoIHgtMmptdmhhcmc3" +
        "YWRlYTM2MjAgFw0yNjAxMDEwMDAwMDBaGA8yMTI2MDEwMTAwMDAwMFowHTEbMBkGA1UEAwwSZC1renZ3bzdrcnQ0NXllY3M1MFkw" +
        "EwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEqE8iJEewEyPPqm/s4FpaAEe6OrKNaL+taoBtMD8gVVzMUpIsPJiRNDITow29K9v4h5no" +
        "Z7o4N0KqNbpw2EPByKOBrTCBqjBYBgNVHREEUTBPghpkLWt6dndvN2tydDQ1eWVjczUubWVzaC5wdYYxcHU6Ly94LTJqbXZoYXJn" +
        "N2FkZWEzNjIvZGV2aWNlL2Qta3p2d283a3J0NDV5ZWNzNTAdBgNVHSUEFjAUBggrBgEFBQcDAQYIKwYBBQUHAwIwDgYDVR0PAQH/" +
        "BAQDAgeAMB8GA1UdIwQYMBaAFNZZvtPyF16e3m9w/Hx2EFS/WeYKMAoGCCqGSM49BAMCA0gAMEUCIEqVg5bHUJqAhvbZLIj7BTs+" +
        "67RV8thzYAEdkJASwTCUAiEAk22Q7rpR+Z+2iRzM7+EUWapGIMJ7u5lfbOZevOdWJmo=")!
    /// Another device, under the root.
    static let otherDeviceCert = Data(base64Encoded:
        "MIIB8DCCAZagAwIBAgIJAN02zc0hEjJUMAoGCCqGSM49BAMCMCwxKjAoBgNVBAMMIVB1cmVQb2ludCBtZXNoIHgtMmptdmhhcmc3" +
        "YWRlYTM2MjAgFw0yNjAxMDEwMDAwMDBaGA8yMTI2MDEwMTAwMDAwMFowHTEbMBkGA1UEAwwSZC1sbHZweWZ2bGl4Mm9oNGJxMFkw" +
        "EwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEnnjJdcZhvJAx0c1r/1ZAdIzUY4mf0JFQIduWGc3/+Vyt8EKd8M2eO+gdegGGbg+6uAIz" +
        "XYX3gGC2Z74GYXNlN6OBrTCBqjBYBgNVHREEUTBPghpkLWxsdnB5ZnZsaXgyb2g0YnEubWVzaC5wdYYxcHU6Ly94LTJqbXZoYXJn" +
        "N2FkZWEzNjIvZGV2aWNlL2QtbGx2cHlmdmxpeDJvaDRicTAdBgNVHSUEFjAUBggrBgEFBQcDAQYIKwYBBQUHAwIwDgYDVR0PAQH/" +
        "BAQDAgeAMB8GA1UdIwQYMBaAFNZZvtPyF16e3m9w/Hx2EFS/WeYKMAoGCCqGSM49BAMCA0gAMEUCIH/fW05X/Sa989y+GxM1aPuL" +
        "Euzn/ec78paxiKcxXoQ6AiEAyB5HUm2qrzICYRnh5Wh5zIXZvfRdZ+FfKEYBX/kV1lE=")!
    /// The device's certificate presented by a server.
    static let deviceAsServer = Data(base64Encoded:
        "MIIB8DCCAZagAwIBAgIJANsy94P6hZVhMAoGCCqGSM49BAMCMCwxKjAoBgNVBAMMIVB1cmVQb2ludCBtZXNoIHgtMmptdmhhcmc3" +
        "YWRlYTM2MjAgFw0yNjAxMDEwMDAwMDBaGA8yMTI2MDEwMTAwMDAwMFowHTEbMBkGA1UEAwwSZC1renZ3bzdrcnQ0NXllY3M1MFkw" +
        "EwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEqE8iJEewEyPPqm/s4FpaAEe6OrKNaL+taoBtMD8gVVzMUpIsPJiRNDITow29K9v4h5no" +
        "Z7o4N0KqNbpw2EPByKOBrTCBqjBYBgNVHREEUTBPghpkLWt6dndvN2tydDQ1eWVjczUubWVzaC5wdYYxcHU6Ly94LTJqbXZoYXJn" +
        "N2FkZWEzNjIvZGV2aWNlL2Qta3p2d283a3J0NDV5ZWNzNTAdBgNVHSUEFjAUBggrBgEFBQcDAQYIKwYBBQUHAwIwDgYDVR0PAQH/" +
        "BAQDAgeAMB8GA1UdIwQYMBaAFNZZvtPyF16e3m9w/Hx2EFS/WeYKMAoGCCqGSM49BAMCA0gAMEUCIQDpT391meCWKpTcvJjgmddk" +
        "kIz4zYl7OvIihxnCqpmFHAIgSpmTiOC7l9KxsEP2pA56W3El2872fFo/W8z3tYTsiu8=")!

    /// PKCS#12 (password `pu`): each server certificate with its key, and its root as the chain.
    static let computerIdentity = Data(base64Encoded:
        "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" +
        "0r21ZIqsddpjhhzSAgIIAA==")!
    static let expiredIdentity = Data(base64Encoded:
        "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" +
        "6hXzOt1xgyxG2pJ5AgIIAA==")!
    static let wrongMeshIdentity = Data(base64Encoded:
        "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" +
        "+nTCMyxepXw1zo9TAgIIAA==")!
    static let impostorIdentity = Data(base64Encoded:
        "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")!
    static let deviceServerIdentity = Data(base64Encoded:
        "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" +
        "ec8EpyTygyrDKsYzAgIIAA==")!

    /// The device certificate with its key (`deviceKey`) and the root: the client identity a
    /// `pu-device/1` session presents (C45).
    static let deviceIdentity = Data(base64Encoded:
        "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" +
        "LIY20gbV9JrcmOzEAgIIAA==")!

    /// B2 (rulings 20, 34): the device certificate over `deviceKey` (its TLS key), carrying the Secure
    /// Enclave SPKI of `otherDeviceKey` in extension 2.25.31565491684413047661678529808063948213,
    /// so its member ID is `otherDevice`.
    static let b2DeviceCert = Data(base64Encoded:
        "MIICUzCCAfigAwIBAgIIEgnu0zdIuRcwCgYIKoZIzj0EAwIwLDEqMCgGA1UEAwwhUHVyZVBvaW50IG1lc2ggeC0yam12aGFyZzdh" +
        "ZGVhMzYyMCAXDTI2MDEwMTAwMDAwMFoYDzIxMjYwMTAxMDAwMDAwWjAdMRswGQYDVQQDDBJkLWxsdnB5ZnZsaXgyb2g0YnEwWTAT" +
        "BgcqhkjOPQIBBggqhkjOPQMBBwNCAASoTyIkR7ATI8+qb+zgWloAR7o6so1ov61qgG0wPyBVXMxSkiw8mJE0MhOjDb0r2/iHmehn" +
        "ujg3Qqo1unDYQ8HIo4IBDzCCAQswDAYDVR0TAQH/BAIwADAOBgNVHQ8BAf8EBAMCB4AwHQYDVR0lBBYwFAYIKwYBBQUHAwEGCCsG" +
        "AQUFBwMCMFgGA1UdEQRRME+CGmQtbGx2cHlmdmxpeDJvaDRicS5tZXNoLnB1hjFwdTovL3gtMmptdmhhcmc3YWRlYTM2Mi9kZXZp" +
        "Y2UvZC1sbHZweWZ2bGl4Mm9oNGJxMHIGE2mvv6W5sIrSpPu3xcDbpqX5yzUEWzBZMBMGByqGSM49AgEGCCqGSM49AwEHA0IABJ54" +
        "yXXGYbyQMdHNa/9WQHSM1GOJn9CRUCHblhnN//lcrfBCnfDNnjvoHXoBhm4PurgCM12F94Bgtme+BmFzZTcwCgYIKoZIzj0EAwID" +
        "SQAwRgIhAOteg7BZ1rZ/D8UKeeu0gb9rBdy/e4nrkPDR0kGCsTcIAiEAmVOt8hRXmh8xbQylGRVbMYoK+ByRePik2SbBYuwWzig=")!
    /// A computer certificate carrying the same extension, which only a device may.
    static let b2ComputerCert = Data(base64Encoded:
        "MIICUzCCAfqgAwIBAgIIJrQQQa3u2skwCgYIKoZIzj0EAwIwLDEqMCgGA1UEAwwhUHVyZVBvaW50IG1lc2ggeC0yam12aGFyZzdh" +
        "ZGVhMzYyMCAXDTI2MDEwMTAwMDAwMFoYDzIxMjYwMTAxMDAwMDAwWjAdMRswGQYDVQQDDBJtLWxsdnB5ZnZsaXgyb2g0YnEwWTAT" +
        "BgcqhkjOPQIBBggqhkjOPQMBBwNCAASoTyIkR7ATI8+qb+zgWloAR7o6so1ov61qgG0wPyBVXMxSkiw8mJE0MhOjDb0r2/iHmehn" +
        "ujg3Qqo1unDYQ8HIo4IBETCCAQ0wDAYDVR0TAQH/BAIwADAOBgNVHQ8BAf8EBAMCB4AwHQYDVR0lBBYwFAYIKwYBBQUHAwEGCCsG" +
        "AQUFBwMCMFoGA1UdEQRTMFGCGm0tbGx2cHlmdmxpeDJvaDRicS5tZXNoLnB1hjNwdTovL3gtMmptdmhhcmc3YWRlYTM2Mi9jb21w" +
        "dXRlci9tLWxsdnB5ZnZsaXgyb2g0YnEwcgYTaa+/pbmwitKk+7fFwNumpfnLNQRbMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE" +
        "nnjJdcZhvJAx0c1r/1ZAdIzUY4mf0JFQIduWGc3/+Vyt8EKd8M2eO+gdegGGbg+6uAIzXYX3gGC2Z74GYXNlNzAKBggqhkjOPQQD" +
        "AgNHADBEAiAGwptw3cQGhqT1F1C8zOxl2tu9n8V5eQ2NEfMJYK0nSgIgIQ3oU8isWgMPTXzd26HeCLBCQ5dhhSzMlE5OTEIrK0k=")!
    /// A device certificate whose extension holds no SPKI.
    static let b2MalformedCert = Data(base64Encoded:
        "MIIB+jCCAaCgAwIBAgIIRS+1EXhec1QwCgYIKoZIzj0EAwIwLDEqMCgGA1UEAwwhUHVyZVBvaW50IG1lc2ggeC0yam12aGFyZzdh" +
        "ZGVhMzYyMCAXDTI2MDEwMTAwMDAwMFoYDzIxMjYwMTAxMDAwMDAwWjAdMRswGQYDVQQDDBJkLWxsdnB5ZnZsaXgyb2g0YnEwWTAT" +
        "BgcqhkjOPQIBBggqhkjOPQMBBwNCAASoTyIkR7ATI8+qb+zgWloAR7o6so1ov61qgG0wPyBVXMxSkiw8mJE0MhOjDb0r2/iHmehn" +
        "ujg3Qqo1unDYQ8HIo4G4MIG1MAwGA1UdEwEB/wQCMAAwDgYDVR0PAQH/BAQDAgeAMB0GA1UdJQQWMBQGCCsGAQUFBwMBBggrBgEF" +
        "BQcDAjBYBgNVHREEUTBPghpkLWxsdnB5ZnZsaXgyb2g0YnEubWVzaC5wdYYxcHU6Ly94LTJqbXZoYXJnN2FkZWEzNjIvZGV2aWNl" +
        "L2QtbGx2cHlmdmxpeDJvaDRicTAcBhNpr7+lubCK0qT7t8XA26al+cs1BAUwAwIBADAKBggqhkjOPQQDAgNIADBFAiBUejMvX+N2" +
        "d+AAYNcv9o4cmjanyz+VfWUpQFuIWu8p0wIhAL3fF11V44Ooj+pFUeLpPcYXsowSSUn3r8eXl+oM4iNt")!

    /// `b2DeviceCert` with its TLS key (`deviceKey`) and the root: a B2 device's client identity.
    static let b2DeviceIdentity = Data(base64Encoded:
        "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")!

    /// Raw P-256 private scalars.
    static let rootKey = Data(base64Encoded: "/je4VeNiGlwTPEw6l4K4cWUoR9LNgPGfRtsPGETkYbk=")!
    static let deviceKey = Data(base64Encoded: "tEsZIncMWf0ZNN8ACN1cMtEhYn+eaEyVWT12LmaF+6Q=")!
    static let otherDeviceKey = Data(base64Encoded: "hEf07ndC2i579+qxilKZONVz+xQQ8hM3xVV4X5U+IPE=")!
    /// The invite's computer: the machine key its certificate carries, an admin's, which signs policies.
    static let computerKey = Data(base64Encoded: "tES4Y04JJB0zVAIw2+14Kcte6HASTj0i42sP/Ca0gJ4=")!
    /// The mesh's recovery key, which signs the admin set.
    static let recoveryKey = Data(base64Encoded: "poosW0v4eoAzROLRkg8Mkafwe04b60XUgOWZDYLzn1w=")!

    /// A format 2 policy envelope (MESH-ISSUE.23): `policy` under admin epoch `epoch`, signed by
    /// `signerKey` as `signer`, with the admin set naming the computer signed by `setKey`.
    static func envelope(policy: [String: Any], signerKey: Data = computerKey, signer: String = computer,
                         setKey: Data = recoveryKey, epoch: Int64 = 1) throws -> Data {
        var policy = policy
        if policy["admin_epoch"] == nil { policy["admin_epoch"] = epoch }
        let admin = try P256.Signing.PrivateKey(rawRepresentation: computerKey).publicKey.derRepresentation
        let set: [String: Any] = ["mesh_id": policy["mesh_id"] ?? meshId, "epoch": epoch,
                                  "admins": [["id": computer, "spki": admin.base64EncodedString()]]]
        func sign(_ object: [String: Any], _ key: Data) throws -> String {
            try P256.Signing.PrivateKey(rawRepresentation: key).signature(for: try MeshJSON.canonical(object))
                .derRepresentation.base64EncodedString()
        }
        return try JSONSerialization.data(withJSONObject: [
            "format": 2, "alg": "ES256", "policy": policy, "signer": signer, "sig": try sign(policy, signerKey),
            "admins": ["set": set, "sig": try sign(set, setKey)],
        ])
    }
}
