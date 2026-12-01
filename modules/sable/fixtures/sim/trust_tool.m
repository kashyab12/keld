// trust_tool: certificate trust evaluation (SecTrust, which asks trustd),
// offline and deterministic: embedded chains, no network fetches, a fixed
// verification date. Under Sable, trustd is the runtime's own, run as a
// separate Sable process behind the Mach bridge (darwin/daemons.rs).
// Chains: github.com as served on 2026-11-30 (Sectigo, USERTrust ECC root
// in the system store), and test certificates made for this fixture
// (self-signed; a leaf signed by a private CA that expired in 2021).
#import <Foundation/Foundation.h>
#import <Security/Security.h>

static NSArray<NSString *> *github(void) { return @[@"MIID9DCCA5ugAwIBAgIQPh1gJrSwrqJ53KLvu87YKzAKBggqhkjOPQQDAjBgMQswCQYDVQQGEwJHQjEYMBYGA1UEChMPU2VjdGlnbyBMaW1pdGVkMTcwNQYDVQQDEy5TZWN0aWdvIFB1YmxpYyBTZXJ2ZXIgQXV0aGVudGljYXRpb24gQ0EgRFYgRTM2MB4XDTI2MTAzMDAwMDAwMFoXDTI3MDEyNzIzNTk1OVowFTETMBEGA1UEAxMKZ2l0aHViLmNvbTBZMBMGByqGSM49AgEGCCqGSM49AwEHA0IABDfKd4nH+v687AH/LbUBuI5oXVsDbbLwRkLBCDbDmYWcrpxd8+9O0uPHpIgjAQ0gBToGy66v4d70x/jgDoosK3ejggKAMIICfDAfBgNVHSMEGDAWgBQXmagEwW/kLXCoChA9A9PpGrgmYzAdBgNVHQ4EFgQUjLAqHq7uhl0AATWx5YtpI6U+PHEwDgYDVR0PAQH/BAQDAgeAMAwGA1UdEwEB/wQCMAAwEwYDVR0lBAwwCgYIKwYBBQUHAwEwSQYDVR0gBEIwQDA0BgsrBgEEAbIxAQICBzAlMCMGCCsGAQUFBwIBFhdodHRwczovL3NlY3RpZ28uY29tL0NQUzAIBgZngQwBAgEwgYQGCCsGAQUFBwEBBHgwdjBPBggrBgEFBQcwAoZDaHR0cDovL2NydC5zZWN0aWdvLmNvbS9TZWN0aWdvUHVibGljU2VydmVyQXV0aGVudGljYXRpb25DQURWRTM2LmNydDAjBggrBgEFBQcwAYYXaHR0cDovL29jc3Auc2VjdGlnby5jb20wJQYDVR0RBB4wHIIKZ2l0aHViLmNvbYIOd3d3LmdpdGh1Yi5jb20wggEMBgorBgEEAdZ5AgQCBIH9BIH6APgAdQBGojlnxg22RofGbz35mZR2k6amESCEV9VV5+PQodm2RgAAAaGKLocgAAAEAwBGMEQCICIQbbpOkqdkpMHlEO4IaqjUE51GdnAX8lTdfJqayeUyAiBW+rfEnQghzD2sljP8DmiE364OeNXjRLnoS4/+EDmBMQB/AKKBABhzThduHUfglUDzgbpUZpfNY6hDUHFuuAlO2vENAAABoYouiCYACAAABQAyHujyBAMASDBGAiEAqR77xK7WOstHFrsyltQlPHqO5UAlaD5EUGgfV+SyHngCIQCTdXIrVaNFlwq2jVoU6eq3LTDtgBbBB8AS6pKHuIF94DAKBggqhkjOPQQDAgNHADBEAiAiIVULRbVeXo166wK3Vp15eud/nlbNTa+j4FUnKD6GYAIgBcK3WmeV05N87KRIoaIV/h97FykBOCulKBsCT9qemhg=", @"MIIDXzCCAuagAwIBAgIQNuBZ7YiN1Xrt1XC2cn+b2jAKBggqhkjOPQQDAzBfMQswCQYDVQQGEwJHQjEYMBYGA1UEChMPU2VjdGlnbyBMaW1pdGVkMTYwNAYDVQQDEy1TZWN0aWdvIFB1YmxpYyBTZXJ2ZXIgQXV0aGVudGljYXRpb24gUm9vdCBFNDYwHhcNMjEwMzIyMDAwMDAwWhcNMzYwMzIxMjM1OTU5WjBgMQswCQYDVQQGEwJHQjEYMBYGA1UEChMPU2VjdGlnbyBMaW1pdGVkMTcwNQYDVQQDEy5TZWN0aWdvIFB1YmxpYyBTZXJ2ZXIgQXV0aGVudGljYXRpb24gQ0EgRFYgRTM2MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEaKGnbAUnBYljHDmn/yUhxe3TLxKYuyzc9VXoSaCEV5F73Fhfa/Si/RMsmwTFW3R9s7J6JpYZFmu4do3vk/Vgl6OCAYEwggF9MB8GA1UdIwQYMBaAFNEi2kxZ8UtfJjiqndbu6w3D+6lhMB0GA1UdDgQWBBQXmagEwW/kLXCoChA9A9PpGrgmYzAOBgNVHQ8BAf8EBAMCAYYwEgYDVR0TAQH/BAgwBgEB/wIBADAdBgNVHSUEFjAUBggrBgEFBQcDAQYIKwYBBQUHAwIwGwYDVR0gBBQwEjAGBgRVHSAAMAgGBmeBDAECATBUBgNVHR8ETTBLMEmgR6BFhkNodHRwOi8vY3JsLnNlY3RpZ28uY29tL1NlY3RpZ29QdWJsaWNTZXJ2ZXJBdXRoZW50aWNhdGlvblJvb3RFNDYuY3JsMIGEBggrBgEFBQcBAQR4MHYwTwYIKwYBBQUHMAKGQ2h0dHA6Ly9jcnQuc2VjdGlnby5jb20vU2VjdGlnb1B1YmxpY1NlcnZlckF1dGhlbnRpY2F0aW9uUm9vdEU0Ni5wN2MwIwYIKwYBBQUHMAGGF2h0dHA6Ly9vY3NwLnNlY3RpZ28uY29tMAoGCCqGSM49BAMDA2cAMGQCMFsKnBQDh64l+v+aUYWjDCJKQMxHUUGmcwAYDIjJ9pbRYItMCIx5xu0oUb6sIfTXqQIwPddcsDE4KdeLu1hJdpHgdLvsHAK3vygyLGujMU9xBJCDackRT93VHEE0gppgNqdV", @"MIIDRjCCAsugAwIBAgIQGp6v7G3o4ZtcGTFBto2Q3TAKBggqhkjOPQQDAzCBiDELMAkGA1UEBhMCVVMxEzARBgNVBAgTCk5ldyBKZXJzZXkxFDASBgNVBAcTC0plcnNleSBDaXR5MR4wHAYDVQQKExVUaGUgVVNFUlRSVVNUIE5ldHdvcmsxLjAsBgNVBAMTJVVTRVJUcnVzdCBFQ0MgQ2VydGlmaWNhdGlvbiBBdXRob3JpdHkwHhcNMjEwMzIyMDAwMDAwWhcNMzgwMTE4MjM1OTU5WjBfMQswCQYDVQQGEwJHQjEYMBYGA1UEChMPU2VjdGlnbyBMaW1pdGVkMTYwNAYDVQQDEy1TZWN0aWdvIFB1YmxpYyBTZXJ2ZXIgQXV0aGVudGljYXRpb24gUm9vdCBFNDYwdjAQBgcqhkjOPQIBBgUrgQQAIgNiAAR2+pmpbiDt+dd34wc7qNs9Xzjoq1WmVk/WSOrsfy2qw7LFeeyZYX8QeccCWvkEN/U0NSt3zn8gj1KjAIns1aeibVvjS5KToID1AZTc8GgHHs3u/iVStSBDHBv+6xnOQ6OjggEgMIIBHDAfBgNVHSMEGDAWgBQ64QmG1M8ZwpZ2dEl23OA1xmNjmjAdBgNVHQ4EFgQU0SLaTFnxS18mOKqd1u7rDcP7qWEwDgYDVR0PAQH/BAQDAgGGMA8GA1UdEwEB/wQFMAMBAf8wHQYDVR0lBBYwFAYIKwYBBQUHAwEGCCsGAQUFBwMCMBEGA1UdIAQKMAgwBgYEVR0gADBQBgNVHR8ESTBHMEWgQ6BBhj9odHRwOi8vY3JsLnVzZXJ0cnVzdC5jb20vVVNFUlRydXN0RUNDQ2VydGlmaWNhdGlvbkF1dGhvcml0eS5jcmwwNQYIKwYBBQUHAQEEKTAnMCUGCCsGAQUFBzABhhlodHRwOi8vb2NzcC51c2VydHJ1c3QuY29tMAoGCCqGSM49BAMDA2kAMGYCMQCMCyBit99vX2ba6xEkDe+YO7vC0twjbkv9PKpqGGuZ61JZryjFsp+DFpEclCVy4noCMQCwvZDXD/m2Ko1HA5Bkmz7YQOFAiNDD49IWa2wdT7R3DtODaSXH/BiXv8fwB9su4tU="]; }
static NSArray<NSString *> *selfsigned(void) { return @[@"MIIDHzCCAgegAwIBAgIUQb2hEOXG5VTXoNG17ogRz6jHcq0wDQYJKoZIhvcNAQELBQAwFDESMBAGA1UEAwwJbG9jYWxob3N0MB4XDTI2MTEzMDEyMTExMFoXDTM2MTEyNzEyMTExMFowFDESMBAGA1UEAwwJbG9jYWxob3N0MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEA7Q5efNwlsPgQ5JUk/xtL4MNKsi5wwhduAfgCGBTpf6PbZg553sFUFUJSp7zMXb5P1mb8NSfrDO08naKsW6Jw/Mu17z12vo9JloWXsO98jdFmSZMym3ncBaC7qXk2KKZHRnEHXUwdH1Rj+QrLd99lTmpT7nrPV1mG5xhPLjfDnUTofZGuvd5gB5/sxvrnLp6/s1NGvU0hKawCCi4zhUDqJfIWMuNbtKiIIaxFfXZWvwI3G0DhmVIF+aT1US12YB0mH1LGeArP1f3VVMCV70SqIW1qTSp+mKcHOMNWAgP4+c7Azzer6MNwS0DPJClo4nSh7EhT/nQWoKJmiX2Qpd4Q3wIDAQABo2kwZzAdBgNVHQ4EFgQUVFFGTO5cbeyXYh3cSU5RU3iuhzswHwYDVR0jBBgwFoAUVFFGTO5cbeyXYh3cSU5RU3iuhzswDwYDVR0TAQH/BAUwAwEB/zAUBgNVHREEDTALgglsb2NhbGhvc3QwDQYJKoZIhvcNAQELBQADggEBAM+rs5/RlJqHCFJq4pnhU9b8iBQQgDHWSSlGyeAURBSc4NgtI8fSWuKxL6TR2zXR+a7cusAc0+GYlxuLUBkbs8CexfrCThET5IC7pRf4LKwXYX7JvbJnK7Qif0CWbBzU3OdxnNVnoZVcxtoQ8al62IjoHZMrCplUpPyEiGUWvbn6js9zBI+3l7WgibiO53LmJ0NcClSpqspB+qIfSODI9aeV5Z2QAFe1q7jm6IMT/rtywph3D0Sd0dPIsHV3WtoO9hPBMwXHz88ze8z7Q2blyCNtaHCRj3riwEjFyg8NZqv4El0BIYGZ4iHsXPxfOBWQFCVnbNDF6aDjXkONcEINYWk="]; }
static NSArray<NSString *> *expired(void) { return @[@"MIIDMDCCAhigAwIBAgIBAjANBgkqhkiG9w0BAQsFADAaMRgwFgYDVQQDDA9TYWJsZSBUZXN0IFJvb3QwHhcNMjAwMTAxMDAwMDAwWhcNMjEwMTAxMDAwMDAwWjAUMRIwEAYDVQQDDAlsb2NhbGhvc3QwggEiMA0GCSqGSIb3DQEBAQUAA4IBDwAwggEKAoIBAQCXVIG/fqKZmBQmfEXh4FQO1+RlYQupgL0+hiHp4TarpuTGbCuwGOHA8aeP4l3va4PrgM+epLbp3oZoAuAi3zGjq3WruHVxdoBSh7LYQkDX2NRB8ZbWYfe7GD51yIlZKv5WQbADHYZ+P3HvTAhIFLowl7zpYd4Xl1Mwbz3fCNw62CH+z+M7/I0gxf+V4Hi34n0X0RnGWaGUcIssEupASJCeVaYCABTF+adIO5t1WqTD5t6/MRAwDHRrUqJVjbafmdLC2wxn/F8ylVyDs5J1oITppjtQrHO1kA9/gH4Dt3iMpUlN9gFivQIbvcWeRKmgj2KhbPujBnr5zyQgeyrjmm89AgMBAAGjgYYwgYMwFAYDVR0RBA0wC4IJbG9jYWxob3N0MAkGA1UdEwQCMAAwCwYDVR0PBAQDAgWgMBMGA1UdJQQMMAoGCCsGAQUFBwMBMB0GA1UdDgQWBBTiELXCI1p36a8Ub6ZOcf+lCm+wkDAfBgNVHSMEGDAWgBRjWGuTGOS3jpn4umOCJf76MkBQ5zANBgkqhkiG9w0BAQsFAAOCAQEAaxRpZKLoaqKocClCRGebFidj/P8r/ZFeP8//zRegpIUU5/9CmX4W0Vt6sCBSKEBK43aevTqMwJDLmsxJGPFVgDoUf0CErJOL2D5pFePXWwYeAKbNcGK67ICPAhirmX1n+oetkMkuTDaWi/WgjTITjGzdx9t4Zza8zg3OQ/9hTP0bDBsjAR+yF0QPuIqikk/PunyrZqLKmg+BGmE+0QIHD0ODxkQ0a46/kl4qqz60y91elMCjbllTV1u0B+wJ3wUlcIzGhl4KNr5lw5AgNAuLc/MpUxZeyOe5SfMRW2IIx70DWQfBdg8/J8caevmx64gozsoUQsPNkTE7h6KlKXiJ/A==", @"MIIDFTCCAf2gAwIBAgIUcUgMXk+nEp9HCIDlTStvQn3qhIMwDQYJKoZIhvcNAQELBQAwGjEYMBYGA1UEAwwPU2FibGUgVGVzdCBSb290MB4XDTI2MTEzMDEyMTExMFoXDTM2MTEyNzEyMTExMFowGjEYMBYGA1UEAwwPU2FibGUgVGVzdCBSb290MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAzbkedjP5x+MWlGOVZJdrVxWX31CWpkNfPWScaofj/fnAuidyKcC773s7cn0GNpplicYbHrky2MuhzC3zfJb3zd02QSJz/0pPtSP1+DCYR7zoufidGSwvQV0RLpTWUrY1wupACZ5pHf1fp23iTsRpFmzqvSck0W0+HX1Rx/6bGbAeYnjLJeAXYx1no2Xb4ajhUemb3Drf7GpivHi4GLx3ozqsCiQUoeoRQs7V4b3SrY6qU839A5wmIr18JlTnsRJqPZdkqe3qZT+Swb52Qeg0brKrbyPUB5J4hvoOClYDKe3VgOBW7aRIZQWGv7+SME20eu69xf61KvJpEGTrMgElyQIDAQABo1MwUTAdBgNVHQ4EFgQUY1hrkxjkt46Z+LpjgiX++jJAUOcwHwYDVR0jBBgwFoAUY1hrkxjkt46Z+LpjgiX++jJAUOcwDwYDVR0TAQH/BAUwAwEB/zANBgkqhkiG9w0BAQsFAAOCAQEAQNnjdNhkeSsw3G5qreDbFr3a6QxDCQoaRJpLeoF0H1Cywdj687JxUzKMZO7hhpmtp58oydlSUMT+jvAfetGNQXKlekEwcmHEWzkOTchRmcrx0+72kaH5zC4xmy4nMOZ81adovY+IqnyX7EZlrPNC5dkO8Ddfyos4RhwwGGi90MGe0DXEYYNq2yK7c9+2YqdsGTbFergsPdNFCh7WsNfHA01P+0zhGajBraggIIp020jNEF39qtP/1xRsLL3U0KtKPugbJmpmTIwhmjc95KqSN05penD2rpwShpiuqzZVHoF3hM2fbEpTyhR27MsMF2FThGN74XFTb3O7rYZZzwjT6w=="]; }

static NSArray *chain(NSArray<NSString *> *b64) {
    NSMutableArray *a = [NSMutableArray array];
    for (NSString *s in b64) {
        NSData *d = [[NSData alloc] initWithBase64EncodedString:s options:0];
        SecCertificateRef c = SecCertificateCreateWithData(NULL, (__bridge CFDataRef)d);
        if (c) [a addObject:(__bridge_transfer id)c];
    }
    return a;
}

static NSDate *day(NSString *iso) {
    NSISO8601DateFormatter *f = [NSISO8601DateFormatter new];
    return [f dateFromString:iso];
}

static void eval(const char *name, NSArray *certs, NSString *host, NSString *when) {
    SecPolicyRef p = host ? SecPolicyCreateSSL(true, (__bridge CFStringRef)host) : SecPolicyCreateBasicX509();
    SecTrustRef t = NULL;
    OSStatus st = SecTrustCreateWithCertificates((__bridge CFArrayRef)certs, p, &t);
    if (st) {
        printf("%-28s create failed %d\n", name, (int)st);
        return;
    }
    SecTrustSetNetworkFetchAllowed(t, false);
    SecTrustSetVerifyDate(t, (__bridge CFDateRef)day(when));
    CFErrorRef err = NULL;
    bool ok = SecTrustEvaluateWithError(t, &err);
    SecTrustResultType r = kSecTrustResultInvalid;
    SecTrustGetTrustResult(t, &r);
    CFArrayRef ch = SecTrustCopyCertificateChain(t);
    printf("%-28s %s result %u error %ld chain %ld\n", name, ok ? "trusted" : "not trusted", (unsigned)r,
           err ? (long)CFErrorGetCode(err) : 0L, ch ? (long)CFArrayGetCount(ch) : 0L);
    if (ch) CFRelease(ch);
    if (err) CFRelease(err);
    CFRelease(t);
    CFRelease(p);
}

int main(void) {
    @autoreleasepool {
        setvbuf(stdout, NULL, _IOLBF, 0);
        NSArray *gh = chain(github()), *ss = chain(selfsigned()), *ex = chain(expired());
        eval("github.com", gh, @"github.com", @"2026-12-01T00:00:00Z");
        eval("github.com leaf only", @[gh[0]], @"github.com", @"2026-12-01T00:00:00Z");
        eval("github.com as example.com", gh, @"example.com", @"2026-12-01T00:00:00Z");
        eval("github.com in 2027-06", gh, @"github.com", @"2027-06-01T00:00:00Z");
        eval("github.com basic X.509", gh, nil, @"2026-12-01T00:00:00Z");
        eval("self-signed localhost", ss, @"localhost", @"2026-12-01T00:00:00Z");
        eval("private CA, expired", ex, @"localhost", @"2026-12-01T00:00:00Z");
        eval("private CA, in 2020-06", ex, @"localhost", @"2020-06-01T00:00:00Z");
        // the same evaluation again: trustd's caches must not change answers
        eval("github.com (again)", gh, @"github.com", @"2026-12-01T00:00:00Z");
        printf("done\n");
    }
    return 0;
}
