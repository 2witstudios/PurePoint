import Foundation

/// Test certificates for the device's enrolment checks (C46), made once with OpenSSL by the mobile
/// lane: a mesh root, the computer that shows the invite, a device, and certificates that must be
/// refused. Valid from 2026-01-01 to 2126-01-01 unless named otherwise. The keys are test keys only.
nonisolated enum MeshEnrollmentFixtures {
    static let meshId = "x-2jmvharg7adea362"
    static let otherMeshId = "x-zhqczj5sngnczkut"
    static let computer = "m-nchvoqmyda2zoosi"
    static let device = "d-kzvwo7krt45yecs5"
    static let otherDevice = "d-llvpyfvlix2oh4bq"

    /// The mesh root (CA).
    static let root = Data(base64Encoded:
        "MIIBoTCCAUegAwIBAgIUEcW+WxNXRGj8W5veNmAD3U+19qgwCgYIKoZIzj0EAwIwLDEqMCgGA1UEAwwhUHVyZVBvaW50IG1lc2gg" +
        "eC0yam12aGFyZzdhZGVhMzYyMCAXDTI2MDEwMTAwMDAwMFoYDzIxMjYwMTAxMDAwMDAwWjAsMSowKAYDVQQDDCFQdXJlUG9pbnQg" +
        "bWVzaCB4LTJqbXZoYXJnN2FkZWEzNjIwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAAQ7BmseYEYDcTLTCdul6FnDp90xHga/Z9yt" +
        "oz26ZLjLxJFMH5Vxspvnp5nrc9RNFHeaqvoYVVvTXAR0AumqwX2Yo0UwQzASBgNVHRMBAf8ECDAGAQH/AgEAMA4GA1UdDwEB/wQE" +
        "AwIBBjAdBgNVHQ4EFgQU1lm+0/IXXp7eb3D8fHYQVL9Z5gowCgYIKoZIzj0EAwIDSAAwRQIhAIGRf/pFEU+ign87HQr5L9dw0Jgh" +
        "q+/qemi960hkYQWcAiBbJoCamMT3f8boAr7BBU9R5ygA7iZ9pn+Av8jcJrek1w==")!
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
        "YdsCAggA")!
    static let expiredIdentity = Data(base64Encoded:
        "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")!
    static let wrongMeshIdentity = Data(base64Encoded:
        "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")!
    static let impostorIdentity = Data(base64Encoded:
        "MIIGZAIBAzCCBhIGCSqGSIb3DQEHAaCCBgMEggX/MIIF+zCCBKoGCSqGSIb3DQEHBqCCBJswggSXAgEAMIIEkAYJKoZIhvcNAQcB" +
        "MF8GCSqGSIb3DQEFDTBSMDEGCSqGSIb3DQEFDDAkBBBKT+iru8zfJKSdGxpPWIIcAgIIADAMBggqhkiG9w0CCQUAMB0GCWCGSAFl" +
        "AwQBKgQQ9Iks0tVKObYLVteZpw+CpoCCBCAv953ZVlZNzHMS9qop0ustQwelIdumZkeY+1cF0NRh9Ubn4pMr935dPo4OoCtrbOam" +
        "ojxglNFWvPVvUhK5ARPjuHHPTmMTyopxXDOq8ocyN+eOtQdSdeIodWFUzjvFqB65Jc8bX7o94naFgg+7GiDOP22Y6keWSArHSQNA" +
        "rYKZXzHXn1un2ZhUyhXYtNDHlk1tzhyA3L7MUb/VXwYcFiKN15oNiIeQSUrEryIDmLX8IQY6DMvLdHN5tnRUuSfI3DS0eBcf6uqt" +
        "u4qOJ8iUoqfnjAmOCrddjSHT1jPtNkU+ygQmHPqGxZUK1WXkptkKqjc3c41gK1Hq+XobwraM1G1w/F6+pVyztNOVH0x1gnTJrgW7" +
        "f7mMpMSjomiNQ0Txj23It/DR/DEGqhXgw/lt8JWmJLawfBez6uva4LIF1Ju3TyvFx41m/aWyEqYjaai09UUZ+98Jvr0RW4+QGdYN" +
        "V3UDeOiYD+TBsUfad4WSX303sb2nnaMeqOkUUFGAMuP/89Qn5kzxX7x7oyL20k55Fx2hEcHPgg2bEYiNaMQjNiWoKiVGkSKXjNXx" +
        "I07SHULbSWNYaTGuSI8m2X12gkPR1NL79qjcti12KqSgt6JLHUKvZn5iIvgNH9IGfC5rjvv2JR4zuTnEjSj7MpAkbKycfzIQy13g" +
        "8U9q8NX+BpHXhgnfNTH23/i4itpIlUyqBvoYB7sRhu+pwVix4QrO4NpfQEmkHCLY7nmJ11O9vCDD9abDVbVvj1NaPyF5TvfCdWj8" +
        "32uITnlyTTmKfOy5d4Gieov3b5U/jSh/0DMvgMcu452ZxEgSaxfj2VPSUYYawadZ5K+k8DiHT+CbdURT417+a6EdqhqCdmBdamrp" +
        "yQRdyZv9oVFtAfWWpEWPRRrFzYXOCW+Z8k3cSxM8/mjq48vhn+XYlGyoYAajkyZCHqyIzODC4nbE45pag7sF4Y0BI4RtxIA+m1zD" +
        "euST9wcjQolfPvJ447tqbPtCCnzbTA1mQfsaRF9/m6q9iOBUqT1gVMPCi91+yZCFayV9XXoI15UZym1oK72cyv0L9KM3NjhWms9S" +
        "9HYsxgM0NxQdgDe1o2Bwcjq+xNpgKeothj3stEdTPdDwnpOf8FmwLe6QEnCj3z5lOk7R53NGetL5T+OmGWZv4NpQ5hHr3eO5LYVn" +
        "5UQX1T28GWYcS66xNCHrlWvNAP4FGf0fTfpxx7j8i6ixkTbDFBEImRr1kR7CBb5ZgaD+hu5IfmVvmUly3ys3xNdZloYrykSph3hL" +
        "3jiAuPwSb2vHm8CLdeQg2Og87IqmF1BkgLm3NDZ8vScqFQTYoYJVxsPgIdFGr6hw0Y51n2LTwzF8W02TmXqTlDe7h6dSXQSDHoh+" +
        "8f/IpGqTtN6mgOhjCZSMj4E8WydC4X3imMm3Dgr4aLMwggFJBgkqhkiG9w0BBwGgggE6BIIBNjCCATIwggEuBgsqhkiG9w0BDAoB" +
        "AqCB9zCB9DBfBgkqhkiG9w0BBQ0wUjAxBgkqhkiG9w0BBQwwJAQQ5f7Gopt+Kllx1/o4v/QEvwICCAAwDAYIKoZIhvcNAgkFADAd" +
        "BglghkgBZQMEASoEEEOn6uSU/vRZx9RQcKiUU34EgZADSIGzBCGOtFXPWxTkzlOQ0MFg1wIOTv4AWdZTCUzqezh3d9QPRPx4J5me" +
        "ma57C1EfgWYiZtsDAIEGHsG98OtSCHff9KBu4zs+97VKZOMD297PJwXl1fbAxvycwcxWeA72TeJ4MZ0UHuE17vvM3gk0pMaY36bc" +
        "dMJsg7+kGPhbmBwWWgUxQbslT8ti+wAh4csxJTAjBgkqhkiG9w0BCRUxFgQUATmOyleQaXa2Ap23U9dfKcHnI1swSTAxMA0GCWCG" +
        "SAFlAwQCAQUABCCRk9xb+iW2xl2EVcCawzi/pj5QzcNyf1CthQ/vSwNPWAQQBNHGIV4iYhD/HCwoRDvt6AICCAA=")!
    static let deviceServerIdentity = Data(base64Encoded:
        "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")!

    /// The device certificate with its key (`deviceKey`) and the root: the client identity a
    /// `pu-device/1` session presents (C45).
    static let deviceIdentity = Data(base64Encoded:
        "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")!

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
        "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" +
        "lE6QqK8EEAbJXd4Uvl9lALAZyuoMn/QCAggA")!

    /// Raw P-256 private scalars.
    static let rootKey = Data(base64Encoded: "/je4VeNiGlwTPEw6l4K4cWUoR9LNgPGfRtsPGETkYbk=")!
    static let deviceKey = Data(base64Encoded: "tEsZIncMWf0ZNN8ACN1cMtEhYn+eaEyVWT12LmaF+6Q=")!
    static let otherDeviceKey = Data(base64Encoded: "hEf07ndC2i579+qxilKZONVz+xQQ8hM3xVV4X5U+IPE=")!
}
