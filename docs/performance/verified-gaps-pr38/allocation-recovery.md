# Allocation ve feature kanıtı: kısmi kurtarma kaydı

**Kanıt teslimi tamamlanmadı.** Bu belge, ortam çevrimdışı olmadan önce doğrulanmış tool çıktıları ve konuşma kaydından yeniden oluşturuldu. Özgün ham DHAT dosyaları, tüm trial dizileri, loglar ve binary arşivleri şu an erişilemiyor. Bu belge ve [allocation-recovery.json](allocation-recovery.json), özgün **135.046 baytlık summary** veya **58.117 baytlık attribution JSON** değildir. Onların SHA256 değerleri yalnız son başarılı yerel doğrulamanın kimlikleridir; bugün erişilebilir olduklarını kanıtlamaz.

Yeni ölçüm, derleme, bootstrap veya hedef değişikliği yapılmadı. Önceden gözlenen sonuçlar aktarılıyor; eksik ham teslim nedeniyle bağımsız yeniden değerlendirme tamamlanamaz.

## Kaynak, karşılaştırma ve yöntem

Final commit: `302cfb063aa7a09c63cb8f5f836a00b42d31b2e4`; ürün SHA256: `9e13a90855cc4f40a7fa53f2f89e9cbc31b977ae6b54ec91a7f759fde709a4c8`.

PR38 baseline: `88d72022b2ab9764522ee0535f8651936162c27e`; ürün SHA256: `70e8913f868b17aaa5942aaa2cc96d45be47f335412d18e318cd57cf7dc48982`.

- Public5 senaryo ×3varyant ×6trial ×N/2N: **180 DHAT süreci**.
- Aktif4 senaryo ×3varyant ×6trial ×N/2N: **144 DHAT süreci**.
- Aynı all-feature seçimiyle önceki sürüm:1senaryo ×2varyant ×6trial ×N/2N: **24 DHAT süreci**.
- Toplam **348 süreç,174 bağımsız çift**. N500/2N1000; her süreçte ayrıca sabit100 warmup isteği.
- Dengeli varyant/senaryo sırası, dönüşümlü N/2N; eşlenmiş trial medyanı için %95 percentile bootstrap,10.000resample,seed1729.
- Valgrind3.24.0,rustc1.100.1,release opt3/debug1; aynı fixture/lock/build korumaları. Aktif features: `auth-api-key,cache-memory,sqlite,schema-validation`.
- Son yerel kontrolde348/348 DHAT noktası başarılı, ham SHA/N2N muhasebesi/binary provenance uyumluydu. Hatalı trial yerine yenisi konmadı.
- Instrumented wall/CPU zamanı sıradan runtime kanıtı sayılmadı. Doğrudan Axum ve önceki APIKit karşılaştırmaları ayrı kaldı.

[Allocation runner](https://github.com/ugur-murat-alt/ApiKit/blob/302cfb063aa7a09c63cb8f5f836a00b42d31b2e4/benchmarks/profile_http_allocations.py),
[idle runner](https://github.com/ugur-murat-alt/ApiKit/blob/302cfb063aa7a09c63cb8f5f836a00b42d31b2e4/benchmarks/profile_feature_idle.py),
[disabled compiler kontrolü](https://github.com/ugur-murat-alt/ApiKit/blob/302cfb063aa7a09c63cb8f5f836a00b42d31b2e4/benchmarks/check_disabled_modules.py)
aynı ürün commit'inde bulunur.

## Dokuz senaryo

Hücreler **allocation/request / allocated B/request** biçimindedir. Medyanlar tabloda3, etkiler6ondalıkla gösteriliyor; elde tutulan hassasiyet JSON'dadır. Count ana sınırı%15,ileri sınırı%5 değişmedi. Statuslar önceki değerlendiricinin sonuçlarıdır; kurtarma sırasında yeniden hesaplanmadı.

| Senaryo | Raw Axum | PR38 | Final | Head/raw count etkisi%, %95CI | Count ana/ileri |
|---|---:|---:|---:|---:|---|
| `/plaintext` | 42.000 / 11885.000 | 35.000 / 15759.000 | 35.000 / 15543.000 | -16.666667 [-16.666667; -16.666667] | met/met |
| `/json` | 46.000 / 12073.000 | 39.000 / 15947.000 | 39.000 / 15731.000 | -15.217391 [-15.217391; -15.217391] | met/met |
| `/echo` | 57.000 / 13385.000 | 50.002 / 17267.232 | 50.000 / 17043.000 | -12.268819 [-12.314537; -12.236842] | met/met |
| `/resources` (0) | 46.000 / 13096.000 | 39.000 / 16970.000 | 39.000 / 16754.000 | -15.217391 [-15.217391; -15.217391] | met/met |
| `/resources` (32) | 46.000 / 13096.000 | 39.000 / 16970.000 | 39.000 / 16754.000 | -15.217391 [-15.217391; -15.217391] | met/met |
| `/auth` | 52.999 / 13271.965 | 44.001 / 16973.112 | 47.000 / 18293.000 | -11.320968 [-11.333321; -11.302313] | met/met |
| `/cache` | 46.080 / 14056.478 | 37.080 / 17964.744 | 39.080 / 18938.760 | -15.190972 [-15.198003; -15.184269] | met/met |
| `/sql` | 61.180 / 22576.131 | 52.528 / 29485.792 | 54.146 / 30441.040 | -11.501294 [-11.996381; -10.889354] | met/met |
| `/schema` | 95.001 / 18110.595 | 68.004 / 19779.096 | 70.010 / 20744.056 | -26.306039 [-26.316398; -26.259704] | met/met |

Public count CI'larının konuşmada kalan nüshası yuvarlaktır; exact float dizisi geri kazanılmış gibi gösterilmedi. Count ile byte farklı ölçütlerdir. Aktif head/raw byte etkileri auth+%37,8399,cache+%34,7320,SQL+%34,8860,schema+%14,7200 olarak gözlendi; count hedefi bu maliyeti gizlemez.

### Aynı features ile önceki sürüm regresyonları

Bu revision lane'de doğrudan Axum primary/advanced hedefleri `not_applicable` kalır.

| Senaryo | Count değişimi%, %95CI | Byte değişimi%, %95CI |
|---|---:|---:|
| `/auth` | 6.817562 [6.799382; 6.825000] | 7.773634 [7.697258; 7.814524] |
| `/cache` | 5.396440 [5.379824; 5.399428] | 5.413133 [5.396661; 5.446407] |
| `/sql` | 2.891329 [1.846939; 4.635665] | 3.145002 [2.962677; 3.473291] |
| `/schema` | 2.937721 [2.909611; 2.998487] | 4.732897 [4.373114; 5.493711] |

Dört aktif senaryonun count ve byte CI'ları sıfırın üstündedir; CPU kazanımları yanında korunur. Public count çoğunlukla aynı kaldı; echo önceki-sürüm count etkisi yaklaşık+%0,0040003,CI[−0,0119987;+0,0299938] ile belirsizdi.

## Kullanılmayan all-feature maliyeti

Aynı all-feature seçimiyle PR38/final json count medyanı **39,003→39**,byte medyanı **50.411,087→16.627B/request**.

- Count etkisi **−%0,00512781**,CI[−0,02307272;0].
- Byte etkisi **−%67,01713825**,CI[−67,01808609;−67,01709970].

Bu sürüm farkı, aynı kaynakta default/all-feature karşılaştırmasıyla karıştırılmadı. Allocation-byte kazanımı public RSS%20 ana sınırını kapatmaz; ayrı HTTP kanıtında RSS hedefi açık kaldı.

## 51 doğrudan Box grubu ve açıklanan maliyet

Son yerel atıfta **51 pozitif caller-prefix grup** ve **60 trial ayrıştırması** doğrulanmıştı. JSON sabit sayısal grupların51'ini konuşmadan yeniden listeler; **özgün tam stack/SHA/pointer listesi ve60trial'ın tüm noktaları kurtarılamadı**.

İlk12 allocator frame'inde doğrudan Box öneki seçilmiş, kümelerin örtüşmediği kontrol edilmişti. Her pozitif değer ilgili6trial'da **1allocation/request** ve sabit byte/request idi. Bunlar bu derlenmiş fixture'daki allocator istekleridir; genel Rust size_of,RSS veya inclusive ancestor self-cost değildir.

| Box | PR38B | FinalB |
|---|---:|---:|
| Public dış request future |4552|4328|
| Public/aktif ManagedBody |464|472|
| Aktif dış request future |4648|4424|
| Aktif schema request future |ayrı Box gözlenmedi|728|
| Aktif schema response future |ayrı Box gözlenmedi|440|
| Auth authorize_request future |ayrı Box gözlenmedi|344|
| Auth API-key authenticator future |424|448|
| Kullanılmayan all-feature dış future |38984|5192|
| All-feature ManagedBody |480|488|

Ayrı Box görülmemesi işin olmadığı anlamına gelmez; future önceki dış allocation içinde bulunabilir. Aktif fixture global schema-validation kurduğundan728+440B'lık iki Box dört aktif rotada da görüldü.

Seçili farklar:

- Public: −224+8=**−216B/request**.
- Auth: −224+728+440+344+24+8=**+1320B/request,+3allocation**.
- Diğer aktif rotalar: −224+728+440+8=**+952B/request,+2allocation**.
- Kullanılmayan all-feature: −33792+8=**−33784B/request**.

Her orijinal trial gerçek toplam/seçili bileşen/atfedilmemiş kalan olarak ayrılmıştı. Kurtarılan byte artık aralığı cache+15,488…+28,144,SQL−101,984…+84,480,schema−114,384…+239,088B/request. Bu artıkların nedeni varsayılmadı; ayrı medyanlar toplanarak kesin ayrışma iddiası kurulmadı.

Hyper/BytesMut okuma buffer'ı çoğu senaryoda raw/base/head'de ortak8192B ve1allocation/request idi; POST echo/schema eğimleri değişkendi. Ortak maliyet APIKit'e özel RSS farkına yazılmaz. OperationContext/authorization/body/registry ancestor toplamları self-cost değildir; ready-first CPU katkısı DHAT-inclusive toplamından çıkarılmaz. Resources0/32 eşit medyanları bütün registry işlemlerinin evrensel sıfır maliyetini kanıtlamaz.

## Final idle

**32/32 süreç**,4varyant ×8trial,3s idle/0,25s örnekleme. Tüm gözlemlerde3kernel thread,10fd,0startup/idle CPUtick vardı.

| Karşılaştırma | IdleRSS etkisi%, %95CI | Process-start-to-listen etkisi%, %95CI |
|---|---:|---:|
| Aynı final kaynak all/default | +91,9015 [87,5150;93,1159] | +40,0890 [27,1702;119,6018] |
| Aynı all-feature final/PR38 | +0,1868 [−2,3824;1,6529] | +2,1903 [−54,8902;46,5779] |

Application-startup yönü belirsizdir. Sıfır tick finite süre/kernel çözünürlüğü gözlemidir; evrensel sıfır CPU değildir. Kernel thread/fd sayımı Tokio task/timer sahipliğini ölçmez. İstek idle'dan sonra gönderilmiş, tam yanıt owned shutdown öncesi doğrulanmıştı. Aynı-source feature ve aynı-feature revision lane'leri ayrı kaldı.

## Disabled30modül kontrolü

Final9e13 izole kopyasında seçili30feature-gated modüle compile-error sentinel eklendi. Aynı path no-feature önce/sonra executable byte'ları aynıydı:

`4dfd866e088a3cb89fbadf9460ab1bf759a9364ee0461c357bfbae7d50299c23`

All-feature pozitif kontrol beklenen101exit ile **30/30exact sentinel** hatası verdi. Kapsam yalnız seçili30modül dosyasıdır; shared dosyalardaki bütün koşullu item'lara genellenmez.30dosyanın tam hash/envanter listesi, mutant source,binary vecompiler logları bu kurtarmada erişilemez; kanıt teslimi eksik kalır.

## Ayrı tutulan ce linkage tanısı

Eski checkpoint `3fb2a45e09a5a4e600f2e6992eb1d951c092ac79`,ürünSHA `ce5961cc14bf1f8dfbf22cdeb15a5d732376ccaed3d2a26cf2aa4d2c84bae4f8`. Bu kaynak final OperationContext Send/Sync lexical-scope düzeltmesinden öncedir; **final9e13 kabulü değildir**.

Aynı absolute izole workspace/all-feature üründe yalnız dormant active fixture modülü/configuration kaldırılmış, --active açıkça reddedilmişti. Public/capacity parity ve negatifactive kontrolü geçti.8çift/16süreç,3s idle,her süreç2000tamjson:32.000yanıt ve48smaps hash'i doğrulandı.

- LoadedRSS **−%27,7724**,CI[−30,1579;−27,5804].
- Startup/idleRSS **−%26,3651**,CI[−27,3743;−25,6266].
- Mapping farkı medyanı executable−980.992B,file-other−1.054.720B,allocator heap0B.
- Her trial sınıf toplamı RSSdelta'sıyla uzlaştı; ayrı medyan toplamları için eşitlik iddiası yok.
- Original iki süreçte startup1tick,diğerlerinde0;controlde0. Idle tick farkları tümünde0.

Bu eski kaynaklı fixture müdahalesi finalbenchmark'ın veya ürün kabulünün yerine geçmez.

## Başarısızlık, belirsizlik ve teslim sınırı

1. Ortam çevrimdışı olduğu için özgün ham dosyaların teslimi **eksik**. Bu yeni iki dosya eksikliği giderilmiş göstermez.
2. İlk compact generator174.714B ile150KB guard'ında çıktı yazmadan başarısız olmuştu. Yerelde generatorv1/failure kaydı tutuldu; yalnız tekrar frame önizlemeleri çıkarılarak135.046B oluştu,ham/sayılar değişmedi. Yerel kayıtlar şu an erişilemiyor.
3. Plaintext allocated-byte CI uçları yaklaşık**3,6e−15floating-point epsilon** ile ters sıralanmıştı. Exact basamaklar bu kayıtta yok. Original sayılar korunmuş, hesaplanıp düzeltilmemişti; count verdict etkilenmedi.
4. Aktif allocation regresyonları, startup belirsizliği ve supersededce kaynağı korundu; başarısız trial yerine yenisi konmadı.
5. N/2N whole-process peak-live/exit-live byte/block değerleri original raporda tutulmuştu; tam aralıklar kurtarılamadı. Uydurulmaz,request başına peak veya leak etiketi verilmez.
6. Ana/ileri hedefler değiştirilmedi. Önceki9count met sonucu ham teslimi tamamlamaz veya bütünürün kabulü vermez.

## Son doğrulanan özgün hash'ler

Aşağıdaki yollar tarihsel evidence konumudur; bu commit'te ham dosya teslimi veya çalışan indirme bağlantısı değildir.

| Artifact | SHA256 |
|---|---|
| `evidence/final-allocation-feature-summary.json` | `50d44aeb80601b48e0bb925658f35e2af4f901a07762f17ecdb4bbada19468cd` |
| `evidence/final-allocation-stack-attribution.json` | `f87ff512d55aaca3bf7484d67c110495e0266ce65ab1dc5636adb6ae0ea1f2ec` |
| `evidence/final-allocation-stack-attribution.md` | `fb5600d32bc560518d886a2f0fc5488bd283351379a6392e1c1c623bba13d77f` |
| `evidence/allocations-final-v2/public/allocations.json` | `3c0051d33ef8b116034424cf2aa44817573919bc62847c6e6d44eb8e4ff053fe` |
| `evidence/allocations-final-v2/active/allocations.json` | `e65cd85d96ddfb6f906b18ebced1138f936a5d933dc7ed94606f2e291fdccf3b` |
| `evidence/allocations-final-v2/all-unused/allocations.json` | `ea9d8457b8beff1fef2e8459bafb604061aed4da73ac4b5e271e1a345b544223` |
| `evidence/idle-final-v2/idle.json` | `fa9b293dd8b422aaf0ae87ffc33a59428fa568f7fba362e3a9eb65c858924182` |
| `evidence/dormant-linkage-runtime-ce/linkage-runtime.json` | `64b86b464cdb255159436fdb6b8a663b21bba6ca35797562c081a0f4c68e9240` |

Özgün summary son kontrolde138JSONpointer/109stackSHA çözmüş, countassessment sözlüklerini aynen taşımış, ce'yi ayırmıştı. Bu tarihsel başarı bugünkü erişilebilirlik anlamına gelmez. Tam paket, özgün dosyalar geri geldiğinde hash'leri eşleştirilip yayımlanarak tamamlanabilir.
