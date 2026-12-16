// 服务端上游（web-server）TLS 配置。
// Vercel Serverless 在 Node 初始化后才注入环境变量，NODE_EXTRA_CA_CERTS 不会生效；
// 因此在应用代码里把官方公开的 TaroMesh Dev CA 追加到公共根证书。
import tls from "node:tls";
import { Agent, setGlobalDispatcher } from "undici";

const DEV_CA = `-----BEGIN CERTIFICATE-----
MIIDVjCCAj6gAwIBAgIUMhcRsnfwnJ+hOD+Ipl4+xbRGnskwDQYJKoZIhvcNAQEL
BQAwMTEYMBYGA1UEAwwPVGFyb01lc2ggRGV2IENBMRUwEwYDVQQKDAxUYXJvTWVz
aCBEZXYwHhcNMjYxMjA4MTQwNDQ5WhcNMjkwMzEyMTQwNDQ5WjAxMRgwFgYDVQQD
DA9UYXJvTWVzaCBEZXYgQ0ExFTATBgNVBAoMDFRhcm9NZXNoIERldjCCASIwDQYJ
KoZIhvcNAQEBBQADggEPADCCAQoCggEBAKqPlzofQ9bpfHwo54vyE2v0YMJ2SB0e
pX8dkpZkLIB3TGs+zj7QaJ4Yv6ZNGeU/O7V8z9VX25VOUiBugiNlKBEbIQ0cmLYr
Xf+u2JQ1TzOApMJsTc+7iWX3Auokxb/yk9S09nQL3u06zZnjjdNRv3EY6BM7XJIF
DalAFpnrB/PIdc5EKRYxqMXEhyIG+IseXCipCL3rAN0duMAA1y3eCounfrtsq1Xz
bcgqliC7++m+u6s1CY0t9edZy5KZAZQesTeq0wTQK3DR5fHH1XvoXGtfs76AiXRs
kTHNmOmrdT1IsHpMbEf9BAeQMnTd2pVaRG2b3KdJxxPl55/ETY7I140CAwEAAaNm
MGQwHQYDVR0OBBYEFCuwYVJeOUUmtmKn7ympG0ztOgJTMB8GA1UdIwQYMBaAFCuw
YVJeOUUmtmKn7ympG0ztOgJTMBIGA1UdEwEB/wQIMAYBAf8CAQAwDgYDVR0PAQH/
BAQDAgEGMA0GCSqGSIb3DQEBCwUAA4IBAQCdvR/nVaXX1YdOqZS69Tc66Jw7VxKj
QyV9ONrhgJyR36YlqrMpquvRuwZYbXz/FX39IqyyeA+AnvRIfJBisvHCb2eq+IeT
iJrAz4w33O1t+x0q9GEuCGx3A9/kcGHki60y8aPXR17bKtESSc3bUN1gZBGdhn8y
Po5mSnLbwG6Wr58Prv99M0cEnkWeC3KBEL7e1vtotWX2UyIinTAIQX8XFbn93+YU
YN922ky5Lmz6WByWq/8KuwOOZko4UVnHHgC9frSyAE+EesqYLFksch4rfm7l0sIH
GeGBJyRJPhQt4dMO5X5/YVM241qniK4TA46W4fYqKCIF7GRy7h1Pe99o
-----END CERTIFICATE-----`;

let configured = false;

export function configureUpstreamTls(): void {
  if (configured) return;
  configured = true;
  const ca = process.env.TAROMESH_UPSTREAM_CA_PEM?.trim() || DEV_CA;
  setGlobalDispatcher(new Agent({ connect: { ca: [...tls.rootCertificates, ca] } }));
}
