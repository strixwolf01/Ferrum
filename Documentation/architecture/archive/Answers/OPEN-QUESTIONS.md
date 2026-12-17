# OPEN-QUESTIONS — پرسش‌های باز و باقی‌مانده‌ی معماری

- **نسخه:** 1.0-draft
- **مبنای استخراج:** O1، O2، O3، ADR-01 تا ADR-28، Architecture Overview و Reviewها
- **وضعیت:** پرسش‌های باز برای تصمیم/تحقیق/آزمایش؛ هیچ موردی صرفاً با حضور در این فایل پذیرفته‌شده نیست.
- **قاعده:** ابتدا P0، سپس P1؛ هر پاسخ باید وضعیت، مالک Subsystem، اثر امنیتی، رفتار خطا و معیار پذیرش داشته باشد.

## راهنمای وضعیت
- `Proposed`: پاسخ پیشنهادی، نیازمند تأیید مالک.
- `Needs Technical Review`: نیازمند تحقیق یا نمونه‌ی فنی.
- `Experiment`: نیازمند آزمایش قابل تکرار.
- `Deferred`: عمداً به مرحله‌ی بعد موکول شده.
- `Change Request`: مستلزم بازنگری ADR پذیرفته‌شده.

## یادداشت تکمیل

همه‌ی ۶۸ پرسش پاسخ پیشنهادی دارند و هیچ‌کدام پذیرفته‌شده محسوب نمی‌شود. هیچ Change Request برای ADR-01 تا ADR-28 لازم نشده است. اعداد و انتخاب‌های سخت‌افزاری باید با نمونه‌ی فنی تأیید شوند.

**ترتیب پیشنهادی تصمیم‌گیری برای P0:**

1. هویت و اختیار: OQ-001 تا OQ-005.
2. چرخه‌ی عمر: OQ-006 تا OQ-010.
3. ایمنی حافظه و Reclamation: OQ-011 تا OQ-017 و OQ-023، OQ-024.
4. ارتباط و ABI: OQ-018 تا OQ-022 و OQ-025، OQ-026.

## P0 — پیش‌نیازهای قراردادهای پایه

### OQ-001 — Capability Revocation Semantics
- آیا Revocation فقط درخواست‌های جدید را رد می‌کند یا عملیات In-flight را نیز تحت تأثیر قرار می‌دهد؟
- چه Resource Classهایی Revocable هستند و کدام‌ها فقط با پایان عمر/Generation بی‌اعتبار می‌شوند؟
- آیا Delegation Chain لازم است قابل پیمایش باشد؟
- **پیشنهاد:** Revocation به‌صورت منطقی و نوع‌محور؛ توقف عملیات جاری و Reclamation قرارداد جداگانه دارند.
- **وضعیت:** Needs Technical Review

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- درخواست جدید فوراً رد می‌شود. In-flight تا نقطه‌ی امن ادامه می‌یابد؛ دسترسی مستمر (Mapping، DMA) ابطال فعال با Completion جدا دارد.
- Revocable: Mapping، Shared Memory، Endpoint، Device، DMA Grant. ارجاع‌های تغییرناپذیر و کوتاه‌عمر می‌توانند فقط با Generation بی‌اعتبار شوند، به شرط اعلام صریح.
- زنجیره فقط برای انواعی که ابطال درختی دارند قابل پیمایش است.

- **گزینه‌ها و trade-off:** فقط درخواست جدید: ساده ولی DMA و Mapping باز می‌مانند. ابطال فوری همه‌چیز: امن‌تر ولی پیچیده و مستعد نیمه‌کاره ماندن.
- **مالک:** Capability Core + مالک Resource
- **اثر امنیتی:** جلوگیری از باقی ماندن اختیار پس از پس‌گیری
- **رفتار خطا:** اگر قطع دسترسی اثبات نشد، وضعیت «ابطال ناتمام» و Quarantine
- **معیار پذیرش:** تست Race میان Revoke و استفاده؛ پس از Completion هیچ دسترسی ممکن نیست

### OQ-002 — Revocation Authority
- چه Principalی می‌تواند Capability را Revoke کند؟
- آیا اختیار Revoke مستقل از اختیار استفاده/Delegate است؟
- اگر Revoke Authority خودش Delegated باشد، چرخه و ابطال آن چگونه کنترل می‌شود؟
- **وضعیت:** Needs Technical Review

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- دارنده‌ی حق Revoke: صادرکننده یا Subsystem مالک، و هر Delegator فقط روی زیردرخت خودش.
- بله، حق Revoke مستقل از Use و Delegate است.
- حق Revoke واگذارشده خودش مشتق و ابطال‌پذیر است؛ رابطه‌ی اشتقاق درخت است (بدون چرخه) و عمق آن سقف دارد.

- **گزینه‌ها و trade-off:** Revoke برای هر دارنده: خطرناک. Registry مرکزی مدیر: مخالف ADR-05. حق صریح: انتخاب پیشنهادی.
- **مالک:** Capability Core
- **اثر امنیتی:** جلوگیری از DoS با ابطال غیرمجاز
- **رفتار خطا:** درخواست غیرمجاز رد و Audit می‌شود؛ ابطال تکراری Idempotent
- **معیار پذیرش:** دارنده‌ی Use بدون حق Revoke نتواند ابطال کند؛ سقف عمق آزموده شود

### OQ-003 — Capability Derivation and Provenance
- حداقل اطلاعات منشأ Delegation چیست؟
- آیا ثبت Provenance در Kernel لازم است یا Subsystem؟
- چطور از Rights Amplification در تبدیل Resource Typeها جلوگیری می‌شود؟
- **پیشنهاد:** Derivation فقط کاهش اختیار؛ Provenance فقط برای Resourceهایی که به Revoke زنجیره‌ای نیاز دارند.
- **وضعیت:** Proposed

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- حداقل: Capability والد، Domain صادرکننده، Rights و Scope اعطاشده، Epoch.
- رابطه‌ی لازم برای ابطال در Kernel؛ تاریخچه‌ی تشخیصی در سرویس Audit.
- تبدیل نوع فقط با عملیات صریح Subsystem مقصد و جدول نگاشت Rights؛ نتیجه هرگز بیش از اختیار ورودی نیست، مگر Subsystem با اختیار مستقل خودش Capability جدید صادر کند.

- **گزینه‌ها و trade-off:** Provenance برای همه: حسابرسی کامل با هزینه‌ی حافظه. فقط انواع نیازمند: سبک‌تر ولی ردگیری محدود.
- **مالک:** Capability Core
- **اثر امنیتی:** جلوگیری از Rights Amplification و Confused Deputy
- **رفتار خطا:** اگر ثبت منشأ ممکن نباشد Delegation شکست می‌خورد
- **معیار پذیرش:** Property Test: Rights مشتق همیشه زیرمجموعه‌ی والد

### OQ-004 — Handle Representation
- آیا Handle شامل Slot، Generation، Table/Domain discriminator است؟
- چه مقدار بیت به هر فیلد اختصاص یابد؟
- سرریز Generation چه رفتاری دارد؟
- آیا Handle در IPC قابل انتقال است یا فقط Capability/Transfer Token؟
- **وضعیت:** Needs Technical Review

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- Slot و Generation؛ Table از Context فراخواننده معلوم است. Discriminator فقط برای تشخیص خطا و اختیاری.
- پیشنهاد اولیه برای Handle 64 بیتی: 32 بیت Slot، 32 بیت Generation؛ پیش از تثبیت ABI بازبینی شود و Userspace آن را Opaque بداند.
- Slot اشباع‌شده بازنشسته می‌شود و Wrap نمی‌شود.
- Handle خام منتقل نمی‌شود؛ Kernel اختیار را منتقل و Handle جدید در مقصد می‌سازد. Transfer Token عمومی فعلاً لازم نیست.

- **گزینه‌ها و trade-off:** Slot تنها: ناامن در Reuse. Slot + Generation: کم‌هزینه (پیشنهادی). عدد تصادفی: جست‌وجوی گران‌تر و بدون نیاز امنیتی.
- **مالک:** Handle Manager
- **اثر امنیتی:** Handle به‌تنهایی مجوز نیست
- **رفتار خطا:** InvalidHandle؛ پر شدن Table خطای ResourceLimit
- **معیار پذیرش:** Fuzz و Property Test؛ شبیه‌سازی اشباع با Generation کوچک

### OQ-005 — Stale Identity and Reuse
- Generation برای هر نوع Resource کجا نگهداری می‌شود؟
- آیا نسل در Reboot یا Restart Service پایدار می‌ماند؟
- آیا wraparound با quarantine/retirement حل می‌شود؟
- **وضعیت:** Needs Technical Review

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- Generation در Metadata مالک نگهداری می‌شود و پس از آزاد شدن شیء در Slot می‌ماند.
- در Reboot پایدار نیست، چون ارجاع زنده باقی نمی‌ماند؛ برای ارجاع پایدار (فایل یا Session) Boot ID یا شناسه‌ی پایدار سرویس لازم است. Restart سرویس Instance ID جدید می‌دهد.
- بله، Retirement برای Slot؛ Quarantine فقط وقتی ایمنی نامعلوم است.

- **گزینه‌ها و trade-off:** شمارنده‌ی سراسری: ساده ولی مخالف مالکیت محلی. Generation هر Subsystem: انتخاب پیشنهادی.
- **مالک:** هر Resource Subsystem
- **اثر امنیتی:** جلوگیری از دسترسی به شیء جایگزین
- **رفتار خطا:** ارجاع کهنه همیشه رد می‌شود
- **معیار پذیرش:** Reuse اجباری و آزمون ارجاع قدیمی برای هر نوع

### OQ-006 — Process/Domain Creation Transaction
- مرز Transaction میان Process، Domain، Address Space و Thread اولیه چیست؟
- اگر تخصیص یکی از اجزا شکست خورد، چه اجزایی Rollback می‌شوند؟
- کدام Resourceها ممکن است بعد از شکست باقی بمانند و Quarantine شوند؟
- **پیشنهاد:** ساخت مرحله‌ای با State موقت و Commit نهایی به Ready.
- **وضعیت:** Proposed

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- Transaction: Process، Domain اصلی، Capability Space و Address Space خالی. بارگذاری Image و Thread اولیه مرحله‌های بعد و پیش از Start هستند.
- با شکست هر جزء، همه‌ی اجزای ساخته‌شده به ترتیب معکوس آزاد و Accounting برگردانده می‌شود.
- فقط منبعی که DMA، Mapping یا Pin نامعلوم دارد قرنطینه می‌شود؛ در ساخت اولیه چنین چیزی انتظار نمی‌رود.

- **گزینه‌ها و trade-off:** Syscall اتمیک بزرگ: ساده برای کاربر ولی انعطاف کم. ساخت مرحله‌ای تا Ready: انتخاب پیشنهادی.
- **مالک:** Process Manager
- **اثر امنیتی:** هیچ Domain نیمه‌ساخته‌ای اجرا یا قابل دسترسی نباشد
- **رفتار خطا:** Process در Failed و سپس Destroy
- **معیار پذیرش:** شکست تزریقی در هر Allocation بدون نشت

### OQ-007 — Process Exit Contract
- Process چه زمانی Exited محسوب می‌شود؟
- آیا Exited منتظر I/O و DMA نیست؟
- چه Resourceهایی مستقل از Process باقی می‌مانند؟
- چه کسی پیگیری Reclamation باقی‌مانده‌ها را برعهده دارد؟
- **پیشنهاد:** پایان Execution و پایان Resource Lifetime جدا باشند.
- **وضعیت:** Proposed

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- Exited: همه‌ی Threadها متوقف، Domain بسته و Handleها آزاد شده‌اند.
- خیر؛ منتظر پایان DMA نمی‌ماند، ولی Buffer و منابع مربوط زنده و منتسب می‌مانند.
- Shared Region با کاربر دیگر، منابع منتقل‌شده، Buffer در DMA و منابع قرنطینه.
- Subsystem مالک هر منبع؛ Accounting تا Reclaim باقی و قابل مشاهده است.

- **گزینه‌ها و trade-off:** انتظار برای همه‌ی I/O: وضعیت ساده ولی Exit ممکن است هرگز تمام نشود. جداسازی اجرا و منبع: انتخاب پیشنهادی.
- **مالک:** Process Manager + Subsystem مالک
- **اثر امنیتی:** منبع Process خارج‌شده پیش از اثبات ایمنی Reuse نشود
- **رفتار خطا:** منبع باقی‌مانده Closing یا Quarantined
- **معیار پذیرش:** Kill حین I/O: Exit کامل می‌شود و Frame تا Completion آزاد نمی‌شود

### OQ-008 — Thread/Domain Binding
- آیا Domain هر Thread در تمام عمر ثابت است؟
- اگر Thread migration در آینده نیاز شود، چه حالت توقف/اعتبارسنجی لازم است؟
- آیا Thread می‌تواند بیش از یک Address Space فعال داشته باشد؟
- **وضعیت:** Proposed

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- بله، در کل عمر ثابت است.
- در آینده: Thread کاملاً متوقف، بدون Syscall یا Lock باز، اعتبارسنجی اختیار در مقصد و تعویض اتمیک؛ ADR جدا لازم است.
- خیر؛ در هر لحظه یک Address Space فعال.

- **گزینه‌ها و trade-off:** Domain ثابت: ساده و قابل اثبات. Migration: IPC سریع‌تر ولی خطر آمیختن اختیار.
- **مالک:** Thread Manager
- **اثر امنیتی:** جلوگیری از نشت اختیار میان Domainها
- **رفتار خطا:** درخواست Migration رد می‌شود (NotSupported)
- **معیار پذیرش:** هیچ API تغییر Domain وجود ندارد؛ Invariant آزموده شود

### OQ-009 — Address Space Sharing
- آیا دو Domain می‌توانند یک Address Space را به اشتراک بگذارند؟
- آیا Shared Mapping فقط از طریق Shared Memory Resource مجاز است؟
- چگونه Permission، COW، Unmap و Revocation میان Domainها هماهنگ می‌شود؟
- **پیشنهاد:** اشتراک مستقیم در First Vertical Slice غیرفعال؛ Shared Memory صریح.
- **وضعیت:** Needs Technical Review

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- در نسخه‌ی اول خیر.
- بله، فقط از طریق Shared Memory Resource.
- هر Domain نگاشت و Permission خود را در سقف Capability دارد؛ Revoke نگاشت همان Domain را حذف و TLB را همگام می‌کند. CoW موکول.

- **گزینه‌ها و trade-off:** اشتراک مستقیم: سریع ولی مرز امنیتی از بین می‌رود. Shared Memory صریح: انتخاب پیشنهادی.
- **مالک:** VMM
- **اثر امنیتی:** حفظ مرز Domain و W^X
- **رفتار خطا:** عدم تأیید Invalidation یعنی عدم Reuse
- **معیار پذیرش:** دسترسی پس از Revoke/Unmap Fault می‌دهد

### OQ-010 — Resource Lifecycle Ownership
- در نبود Owner چه کسی Teardown را آغاز می‌کند؟
- آیا Owner می‌تواند از Resource جدا شود بدون انتقال مالکیت؟
- انتقال مالکیت چه Preconditions و Commit Pointی دارد؟
- **وضعیت:** Needs Technical Review

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- منبع بی‌Owner با پایان آخرین استفاده طبق قرارداد نوع خود، یا با درخواست دارنده‌ی Destroy Capability، توسط Subsystem جمع می‌شود.
- جدا شدن فقط با عملیات صریح و فقط اگر نوع Resource حالت مستقل با مسیر Teardown تعریف‌شده را بپذیرد.
- پیش‌شرط: اختیار Transfer، پذیرش و ظرفیت Owner جدید، نبود Teardown فعال. Commit: تغییر اتمیک رکورد Owner.

- **گزینه‌ها و trade-off:** Owner اجباری برای همه: مخالف ADR-13. منبع مستقل: مجاز و مصوب.
- **مالک:** Subsystem مالک
- **اثر امنیتی:** Transfer اختیار دسترسی ضمنی نمی‌دهد
- **رفتار خطا:** پیش از Commit مالک قبلی؛ نامعلوم: Quarantine
- **معیار پذیرش:** Crash در هر گام به دقیقاً یک وضعیت معتبر برسد

### OQ-011 — Quiescence Proof
- برای CPU Reference، Mapping، Pin، I/O و DMA چه شواهدی Quiescence را اثبات می‌کند؟
- آیا یک Resource چند نوع Quiescence مستقل دارد؟
- Timeout چه‌وقت فقط Busy/Unknown است و چه‌وقت Failure؟
- **پیشنهاد:** Quiescence نوع‌محور و چندمنبعی؛ Unknown هرگز معادل Safe نیست.
- **وضعیت:** Needs Technical Review

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- CPU: خروج از بخش‌های دارای ارجاع. Mapping: حذف PTE و تأیید TLB. Pin: شمارنده صفر. I/O: Completion نهایی. DMA: توقف دستگاه و تأیید IOTLB.
- بله؛ هر کدام مستقل و همه‌ی موارد مرتبط لازم‌اند.
- Timeout تا وقتی پاسخ ممکن است Busy/Unknown؛ پس از اتمام Retry یا Fault سخت‌افزار Failure. در هیچ حالت مجوز Reclaim نیست.

- **گزینه‌ها و trade-off:** شمارنده‌ی واحد: ساده ولی منبع شواهد را پنهان می‌کند. چندمنبعی: انتخاب پیشنهادی.
- **مالک:** Subsystem مالک (شواهد از VMM و Device)
- **اثر امنیتی:** مانع Use-after-free
- **رفتار خطا:** Unknown به Quarantine
- **معیار پذیرش:** تزریق گم شدن هر شاهد؛ Reclaim رخ ندهد

### OQ-012 — Quarantine Semantics
- Quarantine چه عملیات‌هایی را ممنوع می‌کند؟
- آیا فقط Reuse ممنوع است یا Read/Diagnostic هم ممکن است؟
- چه کسی می‌تواند Quarantine را رفع کند؟
- آیا رفع Quarantine نیازمند اثبات تازه‌ی Quiescence است؟
- **وضعیت:** Proposed

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- منع Reuse، Map، Grant، I/O و عملیات عادی.
- فقط خواندن Metadata؛ محتوای منبع تنها وقتی خواندن ایمن باشد و با Capability تشخیصی.
- درخواست توسط Subsystem مالک یا Recovery Agent و اعمال توسط Kernel.
- بله، شواهد تازه لازم است؛ شیء Reclaim و با Generation جدید ساخته می‌شود.

- **گزینه‌ها و trade-off:** فقط منع Reuse: تشخیص آسان ولی خطر خواندن داده. منع کامل: امن‌تر. انتخاب: منع پیش‌فرض با تشخیص محدود.
- **مالک:** Subsystem مالک
- **اثر امنیتی:** جلوگیری از نشت و خرابی
- **رفتار خطا:** تا Reboot باقی می‌ماند و شمرده می‌شود
- **معیار پذیرش:** هر عملیات ممنوع خطای ResourceQuarantined بدهد

### OQ-013 — Reclamation Coordinator
- آیا Reclamation برای هر Resource در Subsystem مالک می‌ماند؟
- چه چیزی صرفاً یک مکانیزم مشترک است و چه چیزی به Coordinator مرکزی نیاز دارد؟
- چگونه از ساخت Global Lifecycle Manager ناخواسته جلوگیری می‌شود؟
- **پیشنهاد:** Subsystem-local teardown؛ Kernel فقط primitiveهای ایمنی را فراهم کند.
- **وضعیت:** Proposed

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- بله، در Subsystem مالک.
- مشترک: Reference Count امن، TLB/IOTLB Completion و Deferred Work. منبع چندسیستمی را مالک اصلی با قراردادهای Release هماهنگ می‌کند.
- هیچ Registry سراسری از همه‌ی Resourceها و هیچ API عمومی Destroy ساخته نشود؛ Coordinator مرکزی فقط با ADR.

- **گزینه‌ها و trade-off:** Coordinator مرکزی: دید یکپارچه ولی تبدیل به Global Manager. محلی: انتخاب پیشنهادی.
- **مالک:** مالک هر Resource
- **اثر امنیتی:** کاهش TCB و وابستگی
- **رفتار خطا:** شکست Teardown محلی مهار و گزارش می‌شود
- **معیار پذیرش:** بازبینی وابستگی: primitive مشترک از Subsystem خاص بی‌خبر باشد

### OQ-014 — User Memory Validation
- کدام APIهای Kernel داده‌ی User را Pin/Copy/Validate می‌کنند؟
- چگونه از TOCTOU بین Validate و Use جلوگیری می‌شود؟
- کدام ورودی‌ها باید Copy-in شوند و کدام‌ها با Pin/Mapping قابل استفاده‌اند؟
- **وضعیت:** Needs Technical Review

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- APIهای محدود و متمرکز User-access؛ دسترسی مستقیم به Pointer کاربر در Rust از طریق Type مجزا ممنوع.
- خواندن یک‌باره در حافظه‌ی Kernel و اعتبارسنجی همان کپی.
- Copy-in: اندازه‌ها، Flagها، Handleها و ساختارهای کنترلی. Pin: فقط داده‌ی حجیمی که Kernel به محتوای پایدارش برای تصمیم امنیتی تکیه نمی‌کند.

- **گزینه‌ها و trade-off:** همیشه Copy: امن و کندتر برای داده‌ی بزرگ. Pin/Map: سریع‌تر ولی محتوا قابل تغییر همزمان.
- **مالک:** VMM + Syscall Layer
- **اثر امنیتی:** Canonical، Range، Overflow، SMAP/SMEP
- **رفتار خطا:** BadAddress بدون Panic
- **معیار پذیرش:** Fuzz اشاره‌گر و تغییر همزمان Buffer

### OQ-015 — Mapping Permission Contract
- مالک تغییر Permission صفحه کیست؟
- W^X چگونه در زمان Transition و JIT مدیریت می‌شود؟
- آیا executable mapping نیازمند امتیاز جداگانه است؟
- **وضعیت:** Needs Technical Review

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- VMM تغییر را اجرا می‌کند، به درخواست دارنده‌ی Capability روی همان Address Space.
- ابتدا حذف W و همگام‌سازی TLB، سپس افزودن X. Alias هم‌زمان W و X ممنوع.
- بله؛ Right جدا برای Executable و امتیاز ویژه‌ی JIT در Package.

- **گزینه‌ها و trade-off:** Mapping دوگانه RW و RX برای JIT: سریع ولی ضد W^X. Transition صریح RW به RX: انتخاب پیشنهادی.
- **مالک:** VMM
- **اثر امنیتی:** W^X و NX
- **رفتار خطا:** Transition ناقص صفحه را غیر Executable نگه می‌دارد
- **معیار پذیرش:** آزمون Fault برای نوشتن روی RX و اجرای RW

### OQ-016 — TLB and Address-Space Lifetime
- چه زمانی Address Space قابل Destroy است؟
- چه کسی تضمین می‌کند هیچ CPU از Root قدیمی استفاده نمی‌کند؟
- Shootdown در تک‌هسته‌ای و بعداً SMP چگونه تکامل می‌یابد؟
- **وضعیت:** Needs Technical Review

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- وقتی Thread فعالی ندارد، ارجاع Kernel/Pin باقی نیست و Root در هیچ CPU بارگذاری نیست.
- VMM با همکاری Scheduler.
- تک‌هسته‌ای: تعویض به Root دیگر و Invalidation محلی. SMP: ردگیری CPUهای فعال، IPI و Acknowledgement.

- **گزینه‌ها و trade-off:** Flush کامل: ساده. ردگیری دقیق CPU: کاراتر و پیچیده‌تر (SMP).
- **مالک:** VMM + Scheduler
- **اثر امنیتی:** جلوگیری از دسترسی با ترجمه‌ی کهنه
- **رفتار خطا:** بدون تأیید، Page Table و Frameها آزاد نمی‌شوند
- **معیار پذیرش:** Destroy و Reuse فوری در Stress؛ بعداً تست Shootdown

### OQ-017 — Shared Memory Contract
- مالک Region چه کسی است؟
- Grant، Map، Unmap و Revoke چه رابطه‌ای دارند؟
- آیا چند Domain می‌توانند هم‌زمان Write کنند؟
- چگونه lifetime از Client/Owner جدا می‌شود؟
- **وضعیت:** Needs Technical Review

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- یک Lifecycle Owner (در ابتدا سازنده).
- Grant اختیار می‌دهد، Map دسترسی ایجاد می‌کند، Unmap فقط آن نگاشت را حذف می‌کند، Revoke نگاشت‌های مشتق از آن Grant را می‌بندد.
- بله، با Capability Write؛ همگام‌سازی محتوا مسئولیت Protocol است.
- مرگ Owner مجوز جدید را متوقف می‌کند و Frameها تا آخرین Mapping/Pin زنده می‌مانند.

- **گزینه‌ها و trade-off:** مالکیت مشترک: انعطاف ولی Teardown مبهم. یک Owner با عمر وابسته به Reference: انتخاب پیشنهادی.
- **مالک:** VMM (Region) + مالک
- **اثر امنیتی:** داده‌ی مشترک همیشه نامعتبر فرض شود
- **رفتار خطا:** PeerLost و حفظ Mapping طرف سالم
- **معیار پذیرش:** Kill هر طرف و Revoke حین نوشتن

### OQ-018 — IPC Ordering Scope
- FIFO در چه Scopeی تضمین می‌شود: Sender، Channel، Endpoint یا کل سرویس؟
- آیا چند Producer ترتیب کلی دارند؟
- آیا Priority Message یا Control Plane می‌تواند ترتیب Data Plane را دور بزند؟
- **پیشنهاد:** فقط ترتیب per-sender/per-channel در صورت نیاز Protocol؛ بدون FIFO جهانی.
- **وضعیت:** Needs Technical Review

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- برای پیام‌های هر فرستنده در هر جهت Channel.
- خیر؛ فقط ترتیب ورود به Queue که تضمین ABI نیست.
- Control Plane می‌تواند Channel یا صف جدا داشته باشد و دور بزند؛ درون یک جریان دور زدن نداریم.

- **گزینه‌ها و trade-off:** FIFO سراسری: استدلال ساده ولی گلوگاه. FIFO محلی: انتخاب پیشنهادی.
- **مالک:** IPC Core
- **اثر امنیتی:** پیام کنترلی زیر Flood گرسنه نماند
- **رفتار خطا:** پیام ردشده در ترتیب جایی ندارد
- **معیار پذیرش:** تست ترتیب با چند Producer

### OQ-019 — IPC Acceptance Point
- پیام از چه نقطه‌ای Accepted محسوب می‌شود؟
- آیا Queue insertion کافی است یا گیرنده باید آن را دریافت کند؟
- اگر Sender بعد از Accept Crash کند، چه تضمینی باقی می‌ماند؟
- **وضعیت:** Needs Technical Review

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- Accepted یعنی ورود اتمیک به Queue همراه Capabilityها. Received حالت بعدی و جدا است و هیچ‌کدام به معنای انجام کار نیست.
- بله، ورود به Queue معیار است.
- پیام در Queue می‌ماند مگر Protocol لغو با مرگ فرستنده را خواسته باشد؛ تضمین اجرا وجود ندارد.

- **گزینه‌ها و trade-off:** دریافت توسط Receiver: معنای قوی‌تر ولی ارسال وابسته به گیرنده. ورود به Queue: انتخاب پیشنهادی.
- **مالک:** IPC Core
- **اثر امنیتی:** انتقال اختیار دقیقاً یک بار
- **رفتار خطا:** Receiver از بین رفت: PeerLost و آزادسازی Capabilityهای صف
- **معیار پذیرش:** Crash دو طرف پیش و پس از Accept

### OQ-020 — IPC Cancellation
- آیا پیام Queued، Delivered و Accepted هرکدام قابل لغو هستند؟
- نتیجه‌ی Race میان Cancel و Receive چیست؟
- آیا Cancel کردن پیام پذیرفته‌شده نیازمند پیام جبرانی است؟
- **وضعیت:** Needs Technical Review

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- Queued: حذف قطعی. Received یا در حال پردازش: فقط درخواست لغو.
- اولین Transition اتمیک برنده است: یا پیام حذف می‌شود یا تحویل.
- اگر اثر Commit شده باشد بله، عملیات جبرانی جدا و متعلق به Protocol؛ Kernel جبران نمی‌کند.

- **گزینه‌ها و trade-off:** حذف از صف همیشه: ساده. لغو کار پذیرفته‌شده: نیازمند همکاری Protocol.
- **مالک:** IPC Core + Protocol
- **اثر امنیتی:** فقط فرستنده یا دارنده‌ی اختیار بتواند لغو کند
- **رفتار خطا:** AlreadyCompleted یا نتیجه‌ی نامعلوم
- **معیار پذیرش:** Race میان Cancel و Receive

### OQ-021 — I/O Cancellation and Commit
- Commit Point برای Block I/O، Network I/O و Device Control چیست؟
- چه زمانی Cancel واقعاً تضمین می‌شود؟
- Partial Completion چگونه گزارش می‌شود؟
- **وضعیت:** Needs Technical Review

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- Block Write: تحویل به Device (Durability جدا). Network: تحویل به صف سخت‌افزار. Control: لحظه‌ی نوشتن Command با اثر جانبی.
- تضمین قطعی فقط پیش از تحویل به سخت‌افزار، مگر دستگاه Abort تأییدشده بدهد.
- تعداد بایت تأییدشده به‌همراه وضعیت؛ باقی‌مانده «نامعلوم».

- **گزینه‌ها و trade-off:** Commit واحد برای همه: غیرواقعی. وابسته به نوع: انتخاب پیشنهادی.
- **مالک:** I/O Manager + Device Subsystem
- **اثر امنیتی:** Buffer پیش از توقف استفاده آزاد نشود
- **رفتار خطا:** CancelRequested تا نتیجه‌ی نهایی
- **معیار پذیرش:** Race و Partial با دستگاه مصنوعی

### OQ-022 — Exactly-once / At-most-once Claims
- کدام عملیات Idempotent هستند؟
- آیا Request ID یا Idempotency Key لازم است؟
- Deduplication در کدام لایه انجام می‌شود و چه مدت State نگه می‌دارد؟
- **پیشنهاد:** هیچ تضمین Exactly-once عمومی؛ semantics نوع‌محور.
- **وضعیت:** Proposed

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- خواندن و عملیات «تنظیم به مقدار»؛ هر Protocol فهرست خود را اعلام کند.
- برای عملیات Non-idempotent قابل Retry بله.
- در سرویس اجراکننده، با پنجره و سقف اعلام‌شده؛ پایداری پس از Restart فقط اگر قرارداد بگوید.

- **گزینه‌ها و trade-off:** Deduplication در Kernel: State نامحدود. در سرویس: انتخاب پیشنهادی.
- **مالک:** Protocol سرویس
- **اثر امنیتی:** Key محدود به هویت Client
- **رفتار خطا:** خارج از پنجره: نتیجه‌ی نامعلوم، بدون اجرای خودکار دوباره
- **معیار پذیرش:** تکرار درخواست و Crash سرویس

### OQ-023 — DMA Stop and Reclamation
- برای هر Device Class چه چیزی پایان DMA را اثبات می‌کند؟
- Reset/Bus Master Disable/IOMMU Invalidation/Cache Maintenance چه ترتیب و پیش‌شرطی دارند؟
- اگر Device غیرقابل توقف باشد چه سیاستی اعمال می‌شود؟
- **وضعیت:** Needs Technical Review

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- Queue Stop یا Reset تأییدشده طبق Device Class (مثلاً Reset کنترلر NVMe، Reset صف VirtIO، یا PCIe FLR).
- توقف Submit، Quiesce/Reset، غیرفعال کردن Bus Master، حذف IOMMU Mapping، انتظار تأیید IOTLB، Cache Maintenance در صورت نیاز، Unpin.
- Isolate با IOMMU و Quarantine حافظه تا Reset سیستم؛ بدون IOMMU، حافظه هرگز Reuse نمی‌شود و اگر دستگاه کنترل‌ناپذیر باشد توقف سیستم.

- **گزینه‌ها و trade-off:** Disable Bus Master تنها: سریع ولی اثبات کافی برای تراکنش‌های در راه نیست. Quiesce/Reset تأییدشده: انتخاب پیشنهادی.
- **مالک:** Device Subsystem + VMM
- **اثر امنیتی:** جلوگیری از نوشتن روی حافظه‌ی بازاستفاده‌شده
- **رفتار خطا:** Quarantine
- **معیار پذیرش:** دستگاه گیرکرده‌ی مصنوعی؛ Frame برنگردد

### OQ-024 — Interrupt Teardown
- چگونه Interrupt Source پیش از آزادسازی Handler/Stack/Device State غیرفعال می‌شود؟
- In-flight ISR و Deferred Work چگونه Drain می‌شوند؟
- آیا Interrupt Affinity و SMP آینده در قرارداد منعکس می‌شود؟
- **وضعیت:** Needs Technical Review

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- ابتدا Mask در دستگاه و Interrupt Controller.
- انتظار پایان ISR، لغو و Flush Work مربوط، سپس آزادسازی Handler، Stack و State.
- قرارداد Unregister همگام‌سازی همه‌ی CPUها را تضمین کند؛ Affinity جزئیات داخلی بماند.

- **گزینه‌ها و trade-off:** آزادسازی مستقیم: ناامن. Mask سپس Drain: انتخاب پیشنهادی.
- **مالک:** Interrupt Core
- **اثر امنیتی:** جلوگیری از Use-after-free در Kernel
- **رفتار خطا:** Drain ناموفق: State حفظ و Vector قرنطینه
- **معیار پذیرش:** Unregister زیر بار Interrupt

### OQ-025 — Syscall Surface
- حداقل Syscallهای لازم برای Vertical Slice چیست؟
- کدام عملیات typed syscall و کدام generic mechanism هستند؟
- چگونه User Pointer، Size، Alignment و Version اعتبارسنجی می‌شوند؟
- **وضعیت:** Proposed

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- Handle close/duplicate با کاهش Rights، ایجاد Process/Domain/Thread و Start/Exit، ایجاد Address Space/Region و Map/Unmap، ایجاد Channel، Send/Receive، Wait، Clock، Debug Log محدود.
- Syscall نوع‌دار برای هر عملیات Subsystem؛ generic فقط Handle و Wait.
- بررسی Range، Alignment، Size/Version؛ فیلد و Flag ناشناخته رد می‌شود.

- **گزینه‌ها و trade-off:** Syscall برای هر عملیات: Type روشن ولی سطح بزرگ. یک Invoke عمومی: کوچک ولی مبهم. ترکیب: انتخاب پیشنهادی.
- **مالک:** Syscall Layer
- **اثر امنیتی:** سطح حمله‌ی کوچک؛ هر عملیات Capability را بررسی کند
- **رفتار خطا:** خطای نوع‌دار بدون اثر جزئی
- **معیار پذیرش:** Fuzz همه‌ی Syscallها و تست نبود اختیار

### OQ-026 — Syscall Error Model
- چه خطاهایی عمومی‌اند و کدام Subsystem-specific؟
- چگونه Partial Completion، WouldBlock، Timeout، Cancelled و PeerLost متمایز می‌شوند؟
- آیا Error ABI extensible است؟
- **وضعیت:** Proposed

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- عمومی: InvalidArgument، BadAddress، InvalidHandle، AccessDenied، ResourceLimit، OutOfMemory، NotSupported. جزئیات I/O و دستگاه مخصوص Subsystem.
- WouldBlock: چیزی شروع نشده. Timeout: پایان انتظار. Cancelled: لغو قطعی. PeerLost: نتیجه احتمالاً نامعلوم. Partial: تعداد انجام‌شده همراه وضعیت.
- بله، با دامنه و کدهای رزرو؛ Runtime کد ناشناخته را حفظ کند.

- **گزینه‌ها و trade-off:** یک فضای تخت: ساده ولی پر از تداخل. دامنه + کد: انتخاب پیشنهادی.
- **مالک:** Syscall Layer
- **اثر امنیتی:** خطا وجود منبع غیرمجاز را افشا نکند
- **رفتار خطا:** کد ناشناخته خطای عمومی تلقی می‌شود
- **معیار پذیرش:** جدول خطا برای هر Syscall و تست تطبیق

## P1 — قراردادهای Subsystem و شروع Vertical Slice

### OQ-027 — Boot Contract Data Model
- حداقل Boot Information لازم چیست؟
- Ownership و Lifetime Boot Memory چه زمانی به Kernel منتقل می‌شود؟
- کدام داده‌ها Copy و کدام Pin/Reserve می‌شوند؟
- **وضعیت:** Needs Technical Review

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- Memory Map، Image Info، Command Line، ACPI RSDP، Framebuffer و SMBIOS/Entropy اختیاری.
- پس از اعتبارسنجی؛ حافظه‌ی Bootloader پس از Copy و خروج از Stack و Page Table آن آزاد می‌شود.
- Copy: ساختارهای Boot و Command Line. Reserve: Image، Framebuffer، ACPI و EFI Runtime.

- **مالک:** Boot Adapter + PMM
- **اثر امنیتی:** داده‌ی Boot نامعتبر فرض شود
- **رفتار خطا:** توقف با پیام Serial
- **معیار پذیرش:** Fuzz روی Parser و Map متناقض

### OQ-028 — Initialization Dependency Graph
- چه اجزایی برای Memory، Interrupt، Timer، Scheduler و Userspace پیش‌نیازند؟
- چرخه‌ی Dependency چگونه تشخیص داده می‌شود؟
- آیا Initialization هر Subsystem دو فاز Prepare/Commit دارد؟
- **وضعیت:** Needs Technical Review

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- ترتیب: Memory و Exception، سپس Interrupt Controller، Timer، Capability، Scheduler، Syscall و Userspace.
- در نسخه‌ی اول ترتیب ثابت است و Typeهای آمادگی چرخه را در Compile-time نمایان می‌کنند؛ تشخیص پویا لازم نیست.
- خیر به‌صورت عمومی؛ فقط جایی که ثبت Callback و فعال‌سازی باید جدا باشند.

- **مالک:** Kernel Init
- **اثر امنیتی:** Userspace پیش از Capability اجرا نشود
- **رفتار خطا:** مرحله‌ی حیاتی: Halt
- **معیار پذیرش:** تزریق شکست هر مرحله

### OQ-029 — Firmware/ACPI Validation
- حد اعتبارسنجی Tableها چیست؟
- کدام Table فسادش Boot را متوقف می‌کند؟
- چگونه Version، Checksum، Length، Pointer و Overlap کنترل می‌شود؟
- **وضعیت:** Needs Technical Review

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- Signature، Length، Checksum، Revision و مرز هر ساختار داخلی.
- ریشه‌ی خراب (RSDP/XSDT) یا MADT لازم: توقف یا Fallback اعلام‌شده؛ غیرضروری: نادیده. DMAR خراب: DMA غیرقابل‌اعتماد ممنوع.
- محاسبه‌ی Overflow-safe، Pointer فقط داخل Memory Map مجاز و رد Overlap ناسازگار.

- **مالک:** Platform Layer
- **اثر امنیتی:** Checksum احراز اصالت نیست
- **رفتار خطا:** Table نادیده و ثبت
- **معیار پذیرش:** Fuzz و Tableهای دستکاری‌شده

### OQ-030 — Interrupt Context Rules
- کدام APIها در Interrupt Context مجازند؟
- چه چیزی Deferred به Worker می‌شود؟
- آیا Locking/Allocation در ISR ممنوع است؟
- **وضعیت:** Needs Technical Review

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- Ack، ثبت وضعیت، Wake و عملیات Atomic کوتاه.
- پردازش داده، تخصیص، Completion سنگین و Recovery.
- بله، Lock مسدودکننده و تخصیص ممنوع؛ SpinLock فقط با Mask سازگار.

- **مالک:** Interrupt Core
- **اثر امنیتی:** جلوگیری از Deadlock و DoS
- **رفتار خطا:** Interrupt Storm: Mask و گزارش
- **معیار پذیرش:** Assert روی Context و تست Storm

### OQ-031 — Timer Contract
- Monotonic Clock از چه منبعی می‌آید؟
- Wall Clock و RTC چگونه از آن جدا می‌شوند؟
- Resolution، Drift و wraparound چه تضمینی دارند؟
- **وضعیت:** Needs Technical Review

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- Invariant TSC در صورت اثبات، وگرنه HPET؛ با انتخاب هنگام Boot.
- Wall Clock برابر Offset قابل تغییر روی Monotonic؛ RTC فقط مقدار اولیه.
- واحد ABI نانوثانیه‌ی 64 بیتی؛ Resolution و Drift گزارش و اندازه‌گیری شوند؛ Wrap سخت‌افزار مدیریت شود.

- **مالک:** Timer/Platform
- **اثر امنیتی:** زمان Monotonic توسط کاربر تغییر نکند
- **رفتار خطا:** Clock ناپایدار: تعویض منبع بدون عقب‌گرد
- **معیار پذیرش:** تست یکنوایی و Wrap

### OQ-032 — Scheduler Baseline
- الگوریتم اولیه چیست؟
- Preemption Point و Tickless/Timer policy چیست؟
- Priority classها چه معنایی دارند؟
- Fairness در تک‌هسته‌ای چگونه اندازه‌گیری می‌شود؟
- **وضعیت:** Experiment

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- Round Robin تک‌هسته‌ای و سپس Priority + Fair.
- Preemption از Timer و Wake؛ ابتدا Tick ساده، Tickless بعداً.
- در ابتدا حداکثر Kernel/System، Normal و Background، با سهم حداقلی.
- نسبت CPU دریافتی و بیشترین زمان انتظار.

- **مالک:** Scheduler
- **اثر امنیتی:** Priority بالا فقط با Capability
- **رفتار خطا:** Thread مخرب سیستم را نگیرد
- **معیار پذیرش:** N Thread پردازشی با سهم متناسب و انتظار محدود

### OQ-033 — Priority Inversion
- کدام Lockها Priority Inheritance لازم دارند؟
- سقف chain و Deadlock handling چیست؟
- آیا در First Vertical Slice نیاز واقعی وجود دارد؟
- **وضعیت:** Deferred

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- فعلاً هیچ‌کدام؛ Mutex باید Owner را ثبت کند.
- در صورت افزودن: عمق محدود و تشخیص چرخه همراه ترتیب Lock.
- خیر، مگر اندازه‌گیری خلاف آن را نشان دهد.

- **مالک:** Scheduler
- **اثر امنیتی:** Inversion می‌تواند DoS شود
- **رفتار خطا:** Watchdog و گزارش
- **معیار پذیرش:** سناریوی سه-اولویتی پایش شود

### OQ-034 — Kernel/User Driver Selection
- معیار مجاز بودن Kernel Driver چیست؟
- چه Device Classهایی ابتدا User Mode Driver می‌شوند؟
- چگونه Driver package امضا/اعتبارسنجی/اعتماددهی می‌شود؟
- **وضعیت:** Needs Technical Review

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- محدودیت سخت‌افزار، Latency اندازه‌گیری‌شده یا نیاز Early Boot.
- Serial پیشرفته، Input و VirtIOهای غیرحیاتی پس از آماده شدن IOMMU و مدل Capability.
- امضای Package، Manifest دستگاه و اختیار؛ Kernel Driver فقط امضای مورد اعتماد. امضا جای Isolation نیست.

- **مالک:** Driver Framework
- **اثر امنیتی:** Driver غیرقابل‌اعتماد بدون IOMMU DMA نگیرد
- **رفتار خطا:** بارگذاری رد می‌شود
- **معیار پذیرش:** Package دستکاری‌شده و دسترسی خارج از Manifest

### OQ-035 — Driver Restart vs Device Reset
- چه چیزی Restart Driver را آغاز می‌کند؟
- چه چیزی Reset سخت‌افزار را مجاز می‌کند؟
- اگر Reset خطرناک یا ناممکن باشد چه Recovery انجام می‌شود؟
- **وضعیت:** Needs Technical Review

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- Crash، Fault یا عدم پاسخ طبق Policy با Backoff.
- اختیار Device Subsystem پس از Isolate؛ Reset مشترک فقط با هماهنگی همه‌ی Functionهای متأثر.
- دستگاه Offline، منابع Quarantine و اعلان؛ Reboot به تصمیم Policy.

- **مالک:** Device Subsystem
- **اثر امنیتی:** Driver جدید State کهنه را معتبر نداند
- **رفتار خطا:** سقف Restart و سپس Offline
- **معیار پذیرش:** Kill زیر بار و Reset ناموفق

### OQ-036 — Device Discovery and Assignment
- Device Identity و Instance Generation چگونه ساخته می‌شود؟
- Assignment به Driver چه اختیارهایی می‌دهد؟
- Hotplug و Device Removal چه قرارداد مشترکی دارند؟
- **وضعیت:** Needs Technical Review

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- هویت از مکان Bus و شناسه‌ی سخت‌افزار (Serial در صورت وجود)؛ هر Attach نسل جدید.
- فقط MMIO، Interrupt و DMA Grant همان Device.
- رویداد Added/Removing/Removed، توقف پذیرش و Fail درخواست‌ها.

- **مالک:** Device Manager + Bus
- **اثر امنیتی:** شناسه‌ی گزارش‌شده‌ی دستگاه قابل جعل است
- **رفتار خطا:** ارجاع قدیمی DeviceRemoved
- **معیار پذیرش:** Hot Unplug و Replug

### OQ-037 — Service Identity
- Service Identity پایدار است یا هر Instance Generation جدید دارد؟
- Client چگونه Instance جدید را از قدیمی تشخیص می‌دهد؟
- Endpoint name reuse چگونه از Stale Connection جلوگیری می‌کند؟
- **وضعیت:** Proposed

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- نام/هویت منطقی پایدار و Instance ID جدید در هر Restart.
- از Instance ID در Handshake و PeerClosed روی Channel قدیم.
- اتصال به Channel بسته است نه نام؛ نام جدید Connection قدیم را منتقل نمی‌کند.

- **مالک:** Supervisor/Discovery
- **اثر امنیتی:** جلوگیری از جعل Instance
- **رفتار خطا:** درخواست قدیمی PeerLost
- **معیار پذیرش:** Restart و استفاده از Channel قدیم

### OQ-038 — Service Supervisor Authority
- Supervisor دقیقاً چه اختیارهایی دارد؟
- آیا می‌تواند Capabilityهای Service را Revoke کند؟
- چگونه Supervisor از تبدیل‌شدن به مالک همه‌ی Resourceها جلوگیری می‌شود؟
- **وضعیت:** Needs Technical Review

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- Start/Stop، Restart، Health و توزیع Capabilityهای اعطاشده به خودش.
- فقط آنچه خودش صادر یا Delegate کرده و حق Revoke دارد.
- بدون Destroy عمومی و بدون مالکیت خودکار؛ Manifest محدودکننده‌ی هر سرویس.

- **مالک:** Supervisor
- **اثر امنیتی:** Supervisor بخشی از TCB و هدف حمله است
- **رفتار خطا:** Crash آن سرویس‌ها را خودکار از بین نمی‌برد؛ در نسخه‌ی اول Recovery Mode
- **معیار پذیرش:** Audit اختیارها و Crash Supervisor

### OQ-039 — Service Dependency Semantics
- Hard/Soft Dependency چگونه تعریف می‌شود؟
- چرخه‌ها چگونه تشخیص داده می‌شوند؟
- Restart وابستگی چه اثری بر Clientها دارد؟
- **وضعیت:** Proposed

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- Hard: بدون آن Ready نمی‌شود؛ Soft: با قابلیت کمتر کار می‌کند.
- تحلیل گراف هنگام بارگذاری؛ چرخه‌ی Hard رد می‌شود.
- PeerLost، اتصال دوباره و Handshake؛ عملیات باز خودکار تکرار نمی‌شود.

- **مالک:** Supervisor
- **اثر امنیتی:** Dependency اختیار نمی‌دهد
- **رفتار خطا:** Degraded
- **معیار پذیرش:** تست گراف و Restart زنجیره‌ای

### OQ-040 — Discovery and Naming
- Naming Service کدام Namespaceها را میزبانی می‌کند؟
- Name Collision و Access Control چگونه مدیریت می‌شود؟
- Discovery به‌تنهایی هیچ Authority ایجاد نمی‌کند؛ Capability چگونه دریافت می‌شود؟
- **وضعیت:** Needs Technical Review

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- فقط نام سرویس‌های منتشرشده، با Namespace محدود هر Session/Domain.
- ثبت نام نیازمند Capability و Collision رد می‌شود.
- پس از Lookup، Naming طبق Policy یک Connect Capability محدود را از سرویس یا Supervisor منتقل می‌کند؛ دانستن نام کافی نیست.

- **مالک:** Discovery Service
- **اثر امنیتی:** جلوگیری از Name Squatting
- **رفتار خطا:** NotFound و AccessDenied بدون افشا
- **معیار پذیرش:** ثبت تکراری و Lookup غیرمجاز

### OQ-041 — Storage Flush and Persistence
- Flush موفق چه تضمینی می‌دهد؟
- Device Cache و Controller Cache چگونه لحاظ می‌شوند؟
- چه زمانی Data Durable اعلام می‌شود؟
- **وضعیت:** Needs Technical Review

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- داده‌هایی که پیش از Flush تأیید شده‌اند طبق قرارداد دستگاه روی رسانه‌ی پایدارند.
- با Flush/FUA؛ Cache فاقد حفاظت برق ناپایدار فرض شود.
- فقط پس از Completion موفق Write و سپس Flush (یا FUA).

- **مالک:** Storage Stack
- **اثر امنیتی:** دستگاه دروغگو خارج از تضمین و مستند
- **رفتار خطا:** Durability نامعلوم
- **معیار پذیرش:** قطع برق مجازی با Write Cache

### OQ-042 — Filesystem Crash Consistency
- اولین Filesystem چه ضمانت Atomicity دارد؟
- Recovery چه زمانی Read-only یا Fail-stop می‌شود؟
- چگونه Crash Injection روی Metadata و Data انجام می‌شود؟
- **وضعیت:** Experiment

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- ابتدا Read-only؛ در Writable اتمیک بودن Metadata و Rename.
- ساختار معتبر ولی Recovery ناقص: Read-only؛ ریشه نامعتبر: Fail-stop آن Volume.
- ثبت دنباله‌ی Write، قطع در هر نقطه و اجرای Checker.

- **مالک:** Filesystem Service
- **اثر امنیتی:** Image دیسک ورودی نامعتبر است
- **رفتار خطا:** Mount رد یا Read-only
- **معیار پذیرش:** همه‌ی نقاط Crash به وضعیت معتبر برسند

### OQ-043 — Filesystem Namespace
- Mount/Namespace متعلق به کدام Service است؟
- Path Resolution و Symlink/Hardlink لازم‌اند؟
- Permission و Capability در Namespace چگونه ترکیب می‌شوند؟
- **وضعیت:** Deferred

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- Mount متعلق به VFS/Filesystem Service با دید هر Domain.
- Path ساده لازم؛ Symlink و Hardlink موکول.
- Directory Capability سقف دسترسی و ACL/Policy کاربر در سرویس؛ اختیار نهایی اشتراک هر دو.

- **مالک:** Filesystem Service
- **اثر امنیتی:** جلوگیری از Traversal و فرار از ریشه
- **رفتار خطا:** خطای مسیر بدون افشا
- **معیار پذیرش:** تست `..` و خروج از Directory Capability

### OQ-044 — Network Service Boundaries
- Device Driver، Link Layer، IP، Transport و Socket API در کدام Serviceها قرار می‌گیرند؟
- Network Namespace و per-domain policy چگونه اعمال می‌شود؟
- Packet Buffer ownership و zero-copy lifetime چگونه کنترل می‌شود؟
- **وضعیت:** Deferred

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- Driver، Network Service (Link، IP، Transport) و Socket API در Runtime.
- Policy و Namespace با Capability در Network Service.
- مالکیت در هر لحظه مشخص و انتقال صریح؛ Zero-copy فقط با Pin تا Completion.

- **مالک:** Network Service
- **اثر امنیتی:** بسته‌ها نامعتبرند
- **رفتار خطا:** Drop با شمارنده و خطای اتصال
- **معیار پذیرش:** Fuzz پروتکل و Kill حین انتقال

### OQ-045 — Graphics and Display Ownership
- کدام Service مالک Display Device است؟
- Clientها چه سطحی از Surface/Buffer authority می‌گیرند؟
- GPU Reset و lost context چگونه گزارش می‌شود؟
- **وضعیت:** Deferred

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- Display Service/Compositor.
- فقط Surface و Buffer خود.
- رویداد ContextLost و ساخت دوباره توسط Client.

- **مالک:** Compositor/GPU Service
- **اثر امنیتی:** عدم خواندن Surface دیگران
- **رفتار خطا:** Buffer نامعلوم Quarantine
- **معیار پذیرش:** Reset مصنوعی

### OQ-046 — Audio and Input Contracts
- Audio Clock، Buffer ownership و latency target چیست؟
- Input focus و privilege برای secure UI چگونه اعمال می‌شود؟
- Device hotplug و service restart چه معنایی دارند؟
- **وضعیت:** Deferred

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- Clock صوت از دستگاه، Buffer با مالکیت صریح و Latency پس از اندازه‌گیری.
- Focus در Compositor و Secure UI مسیر انحصاری.
- PeerLost/DeviceRemoved و اتصال دوباره.

- **مالک:** Audio و Input Service
- **اثر امنیتی:** جلوگیری از Keylogging و ضبط پنهان
- **رفتار خطا:** قطع Stream و آزاد فرض کردن کلیدها
- **معیار پذیرش:** Hotplug و Restart

### OQ-047 — User Identity and Session
- User، Login Session، Process و Execution Domain چه رابطه‌ای دارند؟
- آیا یک User چند Session هم‌زمان دارد؟
- Logout چه اثری بر Processها و Resourceهای delegated دارد؟
- **وضعیت:** Needs Technical Review

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- User هویت سیاستی در Userspace؛ Session مجموعه‌ای از Domain/Processها؛ Kernel فقط Capability را می‌شناسد.
- بله.
- Session منابع صادرشده را Revoke و Processها را طبق Policy متوقف می‌کند؛ منبع منتقل‌شده مستقل فقط اگر صریح مجاز باشد.

- **مالک:** Session/Identity Service
- **اثر امنیتی:** نبود اختیار محیطی بر اساس نام کاربر
- **رفتار خطا:** Revoke ناتمام گزارش و منبع مهار
- **معیار پذیرش:** Logout با Delegation باز

### OQ-048 — Application Sandbox and Packaging
- Package manifest چه اختیارهایی درخواست می‌کند؟
- نصب و اجرا چگونه از اعطای Capability جدا می‌شوند؟
- Update و rollback برنامه چه ضمانتی دارند؟
- **وضعیت:** Needs Technical Review

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- دستگاه، شبکه، مسیر فایل، JIT و سرویس‌ها.
- نصب فقط فایل‌ها را ثبت می‌کند؛ اعطا هنگام اجرا با Policy و رضایت کاربر.
- اتمیک، امضاشده؛ Rollback کد تضمین، Rollback داده فقط با قرارداد برنامه.

- **مالک:** Package Service
- **اثر امنیتی:** Update اختیار جدید را بی‌رضایت نگیرد
- **رفتار خطا:** نسخه‌ی قبلی فعال می‌ماند
- **معیار پذیرش:** قطع حین Update و افزایش Permission

## P2 — امنیت محصول و سرویس‌های پیشرفته

### OQ-049 — Secure Boot Chain
- چه اجزایی امضا می‌شوند؟
- Trust Anchor و Key Enrollment چگونه مدیریت می‌شود؟
- Recovery در صورت Key Rotation یا شکست Verification چیست؟
- **وضعیت:** Deferred

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- Boot Loader، Kernel، Boot Modules و Kernel Driverها.
- کلید Platform/Vendor با امکان ثبت کلید مالک دستگاه.
- کلید همپوشان، فهرست ابطال و Recovery Image امضاشده.

- **مالک:** Boot/Update
- **اثر امنیتی:** زنجیره‌ی اعتماد
- **رفتار خطا:** Boot ناموفق به Recovery
- **معیار پذیرش:** Image دستکاری‌شده و Rotation

### OQ-050 — Disk Encryption and Key Management
- Threat Model در برابر سرقت دیسک چیست؟
- کلیدها کجا نگهداری و چگونه Unlock می‌شوند؟
- Recovery Key و Rotation چگونه کار می‌کند؟
- **وضعیت:** Deferred

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- حفاظت داده‌ی دستگاه خاموش؛ نه سیستم Unlock‌شده.
- Passphrase و اختیاری TPM.
- Recovery Key آفلاین؛ Rotation با بازپوشانی کلید حجم.

- **مالک:** Storage/Key Service
- **اثر امنیتی:** کلید در Log و Dump نیاید
- **رفتار خطا:** عدم Unlock بدون تخریب داده
- **معیار پذیرش:** قطع حین Rotation

### OQ-051 — Cryptographic API
- آیا Kernel primitive رمزنگاری لازم دارد یا سرویس Userspace کافی است؟
- Randomness منبع معتبرش چیست؟
- الگوریتم‌ها و Versioning چگونه مدیریت می‌شوند؟
- **وضعیت:** Needs Technical Review

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- Kernel فقط RNG و حداقل لازم برای Verification؛ بقیه Userspace.
- ترکیب RDSEED/RDRAND، Entropy بوت و منابع دیگر با CSPRNG؛ به یک منبع اعتماد نشود.
- کتابخانه‌ی بازبینی‌شده، شناسه‌ی الگوریتم نسخه‌دار؛ الگوریتم دست‌ساز ممنوع.

- **مالک:** Kernel RNG + Crypto Library
- **اثر امنیتی:** کیفیت تصادفی پایه‌ی امنیت
- **رفتار خطا:** تا Seed کافی، کلید تولید نشود
- **معیار پذیرش:** Test Vector و Boot بدون RDRAND

### OQ-052 — Time and Clock Trust
- Wall Clock قابل تغییر است؛ کدام عملیات به Monotonic Clock نیاز دارند؟
- Timestampهای Audit چگونه مقاوم به عقب‌گردند؟
- Network Time چه سطح اعتمادی دارد؟
- **وضعیت:** Needs Technical Review

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- Timeout، Scheduling و مهلت‌ها Monotonic.
- Sequence Number یکنوا، Boot ID و Wall Clock جدا.
- نامعتبر مگر احراز شود؛ پرش بزرگ ثبت شود.

- **مالک:** Time Service
- **اثر امنیتی:** عقب بردن ساعت اعتبار را احیا نکند
- **رفتار خطا:** زمان نامعلوم اعلام شود
- **معیار پذیرش:** تغییر ساعت در تست

### OQ-053 — Side-channel Scope
- کدام تهدیدهای Timing/Cache/Speculation در Threat Model نسخه‌ی اول‌اند؟
- چه Mitigationهایی معماری‌اند و چه مواردی Platform-specific؟
- آیا Multi-tenant workload هدف نسخه‌ی اول است؟
- **وضعیت:** Needs Technical Review

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- نشت آشکار حافظه و Speculation میان Kernel/User و Domainها در محدوده؛ Timing و Cache پیشرفته خارج و مستند.
- اصل معماری: عدم اشتراک غیرضروری؛ Mitigation وابسته به CPU در Architecture Layer.
- خیر.

- **مالک:** Architecture Layer
- **اثر امنیتی:** تضمین اغراق‌آمیز داده نشود
- **رفتار خطا:** CPU بدون Mitigation لازم گزارش شود
- **معیار پذیرش:** بررسی تنظیمات برای CPU Model

### OQ-054 — Secure UI and Input Trust
- کدام UI برای Credential/Authorization مورد اعتماد است؟
- چگونه App معمولی نمی‌تواند UI جعلی یا Overlay فریبنده بسازد؟
- Input focus و capture چه اختیارهایی می‌خواهند؟
- **وضعیت:** Deferred

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- UI سیستمی متعلق به Compositor/Authorization Service.
- لایه‌ی محافظت‌شده که App نمی‌تواند Overlay کند و نشانه‌ی قابل تشخیص.
- فقط با Capability و نشانگر قابل مشاهده.

- **مالک:** Compositor/Input
- **اثر امنیتی:** ضد Phishing و Capture
- **رفتار خطا:** در خطا Authorization رد شود
- **معیار پذیرش:** تست Overlay و Capture

### OQ-055 — Audit and Privacy
- چه رویدادهایی ثبت می‌شوند؟
- چه داده‌هایی نباید Log شوند؟
- retention، access control و export چگونه کنترل می‌شود؟
- **وضعیت:** Proposed

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- اعطا، Delegation، Revoke، رد دسترسی، نصب و Update.
- Secret، کلید، محتوای پیام، حافظه و ورودی کاربر.
- حجم و مدت محدود، خواندن و Export با Capability.

- **مالک:** Audit Service
- **اثر امنیتی:** حریم خصوصی و ضد دستکاری
- **رفتار خطا:** پر شدن: شمارنده‌ی Drop؛ رویداد حیاتی سهم رزرو
- **معیار پذیرش:** Flood و بررسی Redaction

### OQ-056 — Update Trust and Rollback
- چه چیزی Version جدید را معتبر اعلام می‌کند؟
- Anti-rollback لازم است؟
- چگونه قطع برق و شکست Boot آزمایش می‌شود؟
- **وضعیت:** Deferred

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- امضای معتبر، Version و Metadata هماهنگ.
- بله، با مسیر Recovery مجاز.
- قطع QEMU در نقاط مختلف، Boot Counter و Image خراب.

- **مالک:** Update Service
- **اثر امنیتی:** جلوگیری از Downgrade
- **رفتار خطا:** بازگشت به Slot قبلی
- **معیار پذیرش:** هیچ نقطه‌ی قطع سیستم را غیرقابل Boot نکند

### OQ-057 — Power and Suspend
- کدام Subsystemها Prepare/Commit/Resume دارند؟
- Requestهای فعال چگونه Drain یا Cancel می‌شوند؟
- چه زمانی Suspend امن نیست؟
- **وضعیت:** Deferred

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- Driver، Storage، Network، Graphics، Audio و سرویس‌های دارای State.
- Drain تا مهلت، سپس Cancel طبق Protocol.
- DMA یا Commit نامعلوم و دستگاه بدون قرارداد Resume.

- **مالک:** Power Service + Kernel
- **اثر امنیتی:** Resume قفل و Session را حفظ کند
- **رفتار خطا:** لغو Suspend
- **معیار پذیرش:** Suspend زیر I/O

### OQ-058 — Accessibility and Internationalization
- Accessibility API در کدام لایه است؟
- Locale، Unicode، Font، Input Method و RTL چگونه پشتیبانی می‌شوند؟
- چه مواردی برای Desktop GA معیار پذیرش‌اند؟
- **وضعیت:** Deferred

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- API معنایی در UI Toolkit و سرویس Accessibility.
- UTF-8، ICU-like، Shaping، Input Method و RTL در Userspace.
- پیمایش با Keyboard، Screen Reader پایه، RTL درست (شامل فارسی) و بزرگ‌نمایی.

- **مالک:** Desktop Services
- **اثر امنیتی:** Accessibility قدرتمند است و Capability می‌خواهد
- **رفتار خطا:** Fallback Font و حالت امن
- **معیار پذیرش:** تست فارسی/RTL و Keyboard-only

## P3 — بلوغ و مقیاس‌پذیری

### OQ-059 — SMP Readiness Gate
- چه Invariantهایی باید پیش از SMP ثابت شوند؟
- کدام Lockها یا Atomicها از ابتدا SMP-aware می‌مانند؟
- TLB shootdown، IPI و scheduler migration چگونه آزمایش می‌شوند؟
- **وضعیت:** Deferred

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- Lifecycle، Reclamation، قواعد Lock و Interrupt پایدار و تست‌شده.
- Reference Count، Queueهای مشترک و State سراسری از ابتدا پشت Primitive درست.
- QEMU چندهسته‌ای، Stress، تزریق تأخیر IPI و مدل‌سازی Concurrency.

- **مالک:** Kernel
- **اثر امنیتی:** Race امنیتی
- **رفتار خطا:** عدم تأیید Shootdown یعنی عدم Reuse
- **معیار پذیرش:** Gate کتبی پیش از فعال‌سازی AP

### OQ-060 — ABI Stabilization Gate
- چه Vertical Sliceهایی باید کامل شوند؟
- چه مدت Compatibility لازم است؟
- Deprecation و Feature Negotiation چگونه کار می‌کنند؟
- **وضعیت:** Deferred

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- Boot تا دو سرویس با IPC، Fault، Restart و حداقل یک Driver/I/O.
- پیش از انتشار تعیین شود.
- Version و Feature Query؛ حذف تنها پس از اعلام Deprecation.

- **مالک:** ABI Owner
- **اثر امنیتی:** رفتار ناامن قدیمی قابل حذف باشد
- **رفتار خطا:** نسخه‌ی ناسازگار صریح رد شود
- **معیار پذیرش:** Conformance Test

### OQ-061 — Performance Budget
- Boot time، IPC latency، context switch، memory overhead و UI responsiveness چه هدف‌هایی دارند؟
- معیارها روی چه Hardware/VM baseline سنجیده می‌شوند؟
- چه چیزی مانع بهینه‌سازی زودهنگام می‌شود؟
- **وضعیت:** Experiment

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- Boot، IPC Round-trip، Context Switch، حافظه‌ی پایه و تأخیر UI؛ عدد هدف پس از Baseline تعیین شود.
- یک پیکربندی ثابت QEMU و بعداً یک ماشین مرجع.
- بهینه‌سازی فقط با Profile و بدون نقض Invariant.

- **مالک:** Test/Performance
- **اثر امنیتی:** Fast Path بررسی اختیار را حذف نکند
- **رفتار خطا:** Regression بزرگ CI را هشدار دهد
- **معیار پذیرش:** Benchmark تکرارپذیر

### OQ-062 — Observability Cost
- Trace/Log چه سقف حافظه و CPU دارند؟
- Backpressure و loss policy برای Trace چیست؟
- چگونه از تبدیل Diagnostics به DoS جلوگیری می‌شود؟
- **وضعیت:** Proposed

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- Ring ثابت و بودجه‌ی CPU اندازه‌گیری‌شده؛ Trace غیرحیاتی پیش‌فرض خاموش.
- Drop قدیمی‌ترین با شمارنده؛ بدون Block.
- Rate Limit و سهمیه‌ی هر Producer.

- **مالک:** Diagnostics
- **اثر امنیتی:** ضد DoS و نشت داده
- **رفتار خطا:** اتلاف Trace سیستم را متوقف نکند
- **معیار پذیرش:** Flood Test

### OQ-063 — Crash Dump and Recovery Data
- چه داده‌ای برای Crash Dump امن است؟
- اطلاعات حساس چگونه حذف/محافظت می‌شود؟
- Dump در Kernel Panic و User Service Crash چه تفاوتی دارد؟
- **وضعیت:** Needs Technical Review

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- Register، Stack Trace و Metadata حداقلی.
- حذف صفحه‌های کاربر و کلید، دسترسی محدود و رمزنگاری پس از Disk.
- Panic: مسیر حداقلی Serial/QEMU؛ Service Crash: جمع‌آوری Userspace با Capability.

- **مالک:** Diagnostics
- **اثر امنیتی:** Dump حساس است
- **رفتار خطا:** Dump ناموفق مانع توقف امن نشود
- **معیار پذیرش:** بررسی نبود Secret

### OQ-064 — Compatibility Strategy
- POSIX، Windows API یا Runtime اختصاصی در چه سطحی قرار می‌گیرند؟
- Compatibility Layer چگونه از Kernel Contract جدا می‌ماند؟
- چه APIهایی واقعاً برای هدف Desktop ضروری‌اند؟
- **وضعیت:** Deferred

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- Runtime اختصاصی بومی؛ POSIX لایه‌ی Userspace آینده؛ Windows API خارج از محدوده.
- فقط روی ABI عمومی و بدون اختیار ویژه.
- پس از انتخاب برنامه‌های هدف Desktop.

- **مالک:** Runtime
- **اثر امنیتی:** Compatibility مدل Capability را دور نزند
- **رفتار خطا:** NotSupported صریح
- **معیار پذیرش:** تست برنامه‌های هدف

### OQ-065 — Hardware Support Policy
- حداقل CPU Featureها و RAM/Storage baseline چیست؟
- Unsupported hardware چگونه گزارش می‌شود؟
- Driver signing و certification چه زمانی لازم می‌شوند؟
- **وضعیت:** Needs Technical Review

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- x86_64 و UEFI با APIC؛ فهرست Feature (NX، SMEP/SMAP، Invariant TSC) و حداقل RAM پس از نمونه‌سازی.
- پیام روشن در Early Boot.
- Signing برای Kernel Driver پیش از انتشار عمومی؛ Certification بعداً.

- **مالک:** Platform
- **اثر امنیتی:** نبود Feature امنیتی بی‌صدا پذیرفته نشود
- **رفتار خطا:** توقف یا حالت محدود اعلام‌شده
- **معیار پذیرش:** QEMU با CPU Modelهای مختلف

### OQ-066 — Multi-GPU and Display Topology
- Device ownership، Display routing و GPU context migration چگونه مدل می‌شوند؟
- آیا Hybrid Graphics هدف محصول است؟
- **وضعیت:** Deferred

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- هر GPU یک Device مستقل؛ Routing در Display Service؛ Migration فرض نشود.
- فعلاً خیر.

- **مالک:** GPU Service
- **اثر امنیتی:** جداسازی Context
- **رفتار خطا:** DeviceLost
- **معیار پذیرش:** پس از ورود به دامنه

### OQ-067 — Virtualization and Isolation Extensions
- آیا Hypervisor/VM support در هدف محصول است؟
- آیا IOMMU passthrough و nested virtualization نیاز واقعی دارند؟
- **وضعیت:** Deferred

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- در هدف فعلی نیست.
- فعلاً خیر؛ API نباید امکان آینده را ببندد.

- **مالک:** Platform
- **اثر امنیتی:** Passthrough سطح حمله‌ی بزرگی است
- **رفتار خطا:** NotSupported
- **معیار پذیرش:** Gate جدا پیش از ورود

### OQ-068 — Backup and User Data Recovery
- کدام سرویس مالک Backup policy است؟
- Snapshot و consistency point چگونه تعریف می‌شوند؟
- Restore چگونه با Capability و User Identity تعامل می‌کند؟
- **وضعیت:** Deferred

**پاسخ پیشنهادی** (به ترتیب پرسش‌ها):

- Backup Service با Policy کاربر/مدیر.
- Snapshot سرویس Filesystem همراه Quiesce برنامه.
- Restore داده، نه Capability؛ اختیار دوباره اعطا و هویت کاربر نگاشت شود.

- **مالک:** Backup Service
- **اثر امنیتی:** Backup رمزنگاری‌شده و محدود
- **رفتار خطا:** Restore ناقص داده‌ی قبلی را خراب نکند
- **معیار پذیرش:** Restore آزمایشی

## قواعد تبدیل سؤال به تصمیم
1. پاسخ باید مسئله، گزینه‌ها، trade-off، invariant، failure behavior و test داشته باشد.
2. اگر موضوع با ADR موجود تعارض دارد، Change Request مستقل لازم است.
3. اگر موضوع فقط جزئیات یک Subsystem است، لزوماً ADR سطح معماری نمی‌خواهد؛ Contract یا Design Note کافی است.
4. ADR-29 به بعد تا زمانی که این فهرست تجمیع و اولویت‌بندی نشده، شماره‌گذاری قطعی نمی‌شود.
