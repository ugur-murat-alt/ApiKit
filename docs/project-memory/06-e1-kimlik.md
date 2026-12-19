# E1 kimlik çalışması

> Proje belleğinin bir parçası: [dizin ve güncel durum](README.md). İçerik 16 Aralık 2026 kaydıdır (inceleme ağacı `46cefa3`); sonraki tarihli eklemeler kendi tarihleriyle işaretlidir.

## 8. E1 kimlik çalışmasının öyküsü

### 8.1 Neden gerçek bir kimlik uygulaması kuruldu?

Basit bir API anahtarı kontrolü, bir kullanıcının giriş yapmasını, oturum yenilemesini, tercihlerini güncellemesini ve farklı bir tenant’ın verisinden ayrılmasını gösteremez. E1 bu nedenle gerçek Keycloak, OIDC, PKCE, PostgreSQL, sunucu taraflı oturum, tarayıcı çerezi ve Outbox kullanan iki örnek üzerine kuruldu. Biri APIKit, diğeri doğrudan Axum ile aynı kabul sözleşmesini uyguladı.

| İşlem grubu | Dondurulan 14 HTTP işlemi |
|---|---|
| Oturum açma, 2 | `GET /auth/login`, `GET /auth/callback` |
| Yenileme ve çıkış, 2 | `POST /auth/refresh`, `POST /auth/logout` |
| Profil, 2 | `GET /me`, `PATCH /me` |
| Tercihler, 2 | `GET /me/preferences`, `PUT /me/preferences` |
| Oturum yönetimi, 3 | `GET /me/sessions`, `DELETE /me/sessions/{session_id}`, `DELETE /me/sessions` |
| Kullanıcı dizini, 2 | `GET /users`, `GET /users/{user_id}` |
| Etkin izinler, 1 | `GET /me/permissions` |

Tarayıcıda yönlendirme, çerez, CSRF ve oturum davranışı birlikte sınandı. Kimlik elde edildikten sonra tenant üyeliği ve nesneye erişim ayrıca doğrulandı. Örneğin yabancı tenant’a ait bir kullanıcı kaydı ile bulunmayan kayıt aynı dış yanıtı vermelidir. Profil güncellemesinin ilgili olayla birlikte kayda geçmesi de kabulün parçasıdır.

Tarihsel bir gerçek tarayıcı, servis ve SDK koşusunda APIKit 22/22, Axum 22/22 olmak üzere **44/44** vaka geçti. Bu sayı 44 ayrı endpoint anlamına gelmez.

### 8.2 İlk başarısızlık ve yapılan düzeltmeler

İlk örnekte uygulama daha fazla altyapı kodu yazıyor, kimliği doğrulanmış `GET /me` çağrısında tepe RSS medyanı 18,45 MiB’ye çıkıyordu. Axum tarafı 10,80 MiB idi. Eşleştirilmiş fark %71,16 olarak raporlandı. Bu sonuç küçük bir public endpoint ölçümünden çıkarılamazdı.

Ardından ortak OIDC işlemleri isteğe bağlı adaptöre alındı, doğrulanmış bağlam tipli hâle getirildi, standart hata şemaları paylaşılmaya başlandı. Dağıtım için gerekenler ile CLI’nin uygulama içine gömüldüğü derlemenin maliyetleri ayrı izlendi.

| Ölçüm grubu | Axum’a göre RSS ek maliyeti | Yorum |
|---|---:|---|
| İlk E1 aktif ölçümü | +%71,16 | 12 tur, 57.038 başarılı istek. |
| Dağıtım, standart şemalar paylaşılmadan | +%32,13 | Yeni uygulama ve derleme düzeni. |
| Dağıtım, şemalar paylaşıldıktan sonra | +%23,93 | %95 aralık +%22,16 ile +%25,13. |
| CLI gömülü ayrı ölçüm | +%47,65 | Aynı kapsamda dağıtım profiliyle karıştırılmamalı. |
| #50 ara raporu `5924e53` | Dağıtım +%19,25, gömülü +%45,62 | Dağıtım medyanı %20 sınırının altında. Kesin kabul için aralık ve güncel aday verisi gerekli. |

**Ders.** Kimlik doğrulama modülünün maliyeti ile kimlik kullanan tüm uygulamanın maliyeti aynı değildir. #52’deki kısa `/auth` ölçümü, gerçek sağlayıcıyla oturum açılan E1 deneyini güncellemez.

**Kaynaklar** · [E1 kabul sözleşmesi](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/E1-IDENTITY-ACCEPTANCE.md) · [E1 API değişiklikleri](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/E1-API-CHANGES.md) · [Deneylerin ayrıntıları](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/E1-IDENTITY-EXECUTION.md)
