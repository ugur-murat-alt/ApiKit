# Elenen ve kısmen başarılı denemeler

> Proje belleğinin bir parçası: [dizin ve güncel durum](README.md). İçerik 16 Aralık 2026 kaydıdır (inceleme ağacı `46cefa3`); sonraki tarihli eklemeler kendi tarihleriyle işaretlidir.

## 13. Elendiği hâlde unutulmaması gereken denemeler

### 13.1 Başarısız ve kısmen başarılı yaklaşımlar

| Deneme | Gözlem | Karar ve tekrar deneme şartı |
|---|---|---|
| Normal ve 404/405 yollarını aynı tip üzerinden geçirmek | İlk yaklaşım her hata yanıtına yaklaşık 18 ek tahsis getirdi. Durumu başlangıçta bağlayan ikinci yaklaşımda hâlâ yaklaşık 10 ek tahsis vardı. | O turda iki aday da elendi. Üçüncü adayda 404 yaklaşık 45, 405 yaklaşık 49 tahsiste kaldı ve 1.176 bayt tasarruf sağlandı. Gelecek refactor’da hata yolu da ölçülmeli. |
| İki korelasyon başlığını ortak alanda tutmak | 36 ve 55 baytlık iki tahsis, 104 baytlık tek alana dönüştü. | Bir tahsis azaldı, toplam 13 bayt arttı. Sayı ve boyut birlikte raporlanmalı. |
| Tamamlanmış wrapper alanını tekrar kullanmak | Bir 1 MiB deneyinde CPU +%12,95, başka çekirdeklerdeki tekrarda −%0,03. 64 KiB’de iki medyan da yükseldi ve aralıklar sıfırı içerdi. | Sınırlandırılmış yöntem adayda kaldı. CPU faydası kanıtlanmadı. Tekrar kullanım açık ve kapalıyken eş koşul gerekli. |
| Profil güdümlü optimizasyon, PGO | 212.992 hatasız işlem. APIKit’in kendi RSS’i %4,90–7,31 düştü. Aynı şekilde eğitilen Axum’a göre hâlâ +%6,78–10,37. | Varsayılan yapılmadı. Eğitimin temsili, tekrarlanabilirliği ve eşit uygulanması gerekli. |
| Yalnız APIKit paketlerinde `opt-level=s` | Ayrı 212.992 işlemde eşlenmiş RSS farkı +%3,39–5,73’e indi. 4 KiB WebSocket ve 64 KiB yüklemede CPU medyanları yükseldi, aralıklar genişti. | Hız riski açıklanmadan genel derleme profili değiştirilmedi. |
| Bağlayıcıda fonksiyon sıralaması, ilk tur | 6.448.197 hatasız istek. İki uygulama da yeniden sıralanınca plaintext RSS farkı +%20,49’dan +%9,10’a, echo +%20,04’ten +%11,44’e indi. | Rust sembol son ekleri değiştiği için bir kısım fonksiyon eşleşmedi. Profil yenilendi. |
| Bağlayıcıda yenilenen sıralama, ikinci tur | 6.180.641 hatasız istek. Eşdeğer Axum’a göre kalan RSS farkı plaintext +%15,17, echo +%16,21. APIKit’in kendi varsayılanına göre plaintext hacmi %5,45 düştü. | Varsayılan profil korundu. Aynı ikili dosya düzenini başka sürüme taşımaya güvenilmemeli. |

İkinci yerleşim çalışması özellikle önemlidir. APIKit kendi önceki hâline göre yaklaşık %15 daha az RSS kullanırken aynı teknik Axum’a da yaklaşık %11–12 kazandırdı. Bir optimizasyonun ürün içi faydası ile rakibe karşı avantajı ayrı ölçülmelidir.

### 13.2 İlk sonuca bakılarak karar verilseydi

#52 son yerel public karşılaştırmasında sıfır kaynaklı isteğin CPU maliyeti `cb5fc04`’e göre +%12,46 göründü. Aynı değişkenler başka çekirdeklerde 12 kez tekrarlandığında sonuç +%2,24 oldu. %95 aralık −%9,37 ile +%8,37 arasındaydı. Yeni seri 72 süreç koşusu ve 6.701.361 hatasız yanıt içeriyordu.

Bu tekrar ilk sonucu geçersiz kılmaz. Olabilecek gerilemenin büyüklüğü ve kalıcılığı belirsiz kaldı. Aday lehine olan son seriyi seçip önceki seriyi gizlemek, ilk ölçüme dayanarak bütün düzenlemeyi geri almak kadar yanıltıcı olurdu.
