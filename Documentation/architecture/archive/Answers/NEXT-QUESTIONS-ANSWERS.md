# NEXT-QUESTIONS — پرسش‌های مرحله‌ی بعد طراحی Ferrum

- **نسخه:** 1.0-draft
- **هدف:** تبدیل معماری سطح بالا به قراردادهای قابل پیاده‌سازی، بدون شروع زودهنگام Implementation.
- **مبنای تصمیم:** ADR-01 تا ADR-28 پذیرفته‌شده.
- **رابطه با OPEN-QUESTIONS:** این سند پرسش‌های عمیق‌تر و مرحله‌ی بعدی را تعریف می‌کند؛ موارد باز بنیادی در OPEN-QUESTIONS باقی می‌مانند.

## روش پاسخ‌گویی

برای هر سؤال ثبت شود:
- وضعیت: Proposed / Needs Technical Review / Experiment / Deferred.
- مسئولیت Subsystem.
- Invariants و Authority checks.
- Normal path و Failure path.
- Resource lifetime و Quiescence.
- Error/result semantics.
- آزمون Unit، Property، Integration یا Fault Injection.
- اثر احتمالی بر ABI و ADR.

---

# NQ-01 — Kernel Object/Handle/Capability Contracts

### NQ-01.1 — Handle Table Ownership
- Handle Table دقیقاً متعلق به Execution Domain است یا در یک Process container نگهداری می‌شود؟
- آیا Domain می‌تواند چند Table داشته باشد؟
- Table lifetime با Domain Closing چه رابطه‌ای دارد؟

### NQ-01.2 — Handle Lookup Atomicity
- Lookup و Close هم‌زمان چه نتیجه‌ای دارند؟
- آیا عملیات پس از Lookup یک Reference/Pinned Operation Token می‌گیرد؟
- چگونه از ABA و reuse در زمان عملیات جلوگیری می‌شود؟

### NQ-01.3 — Capability Validation Point
- اعتبار Capability فقط هنگام ورود Syscall بررسی می‌شود یا در نقطه‌ی مصرف حساس نیز لازم است؟
- اگر عملیات چند مرحله دارد، کدام مرحله authority را تثبیت می‌کند؟
- چه زمانی لازم است Capability دوباره بررسی شود؟

### NQ-01.4 — Rights Taxonomy
- Rights عمومی مثل READ/WRITE/CONTROL/TRANSFER مفیدند یا هر Resource Type مجموعه‌ی خاص خود را دارد؟
- آیا Rights bitmask مشترک به معنای Universal Resource Object می‌شود؟
- چگونه حق Control از حق Use جدا می‌شود؟

### NQ-01.5 — Capability Transfer
- انتقال Capability به Channel چه زمانی Commit می‌شود؟
- اگر Queue پر یا Peer بسته باشد، Capability در فرستنده باقی می‌ماند؟
- آیا انتقال Move است، Copy/Derive است یا هر دو در قالب عملیات جدا؟

### NQ-01.6 — Capability Escrow
- آیا Resource می‌تواند هنگام عملیات موقتاً در Escrow باشد؟
- چه کسی در زمان Escrow مالک Lifecycle می‌ماند؟
- Failure قبل و بعد از Commit چه نتیجه‌ای دارد؟

### NQ-01.7 — Capability Audit
- Audit event شامل چه حداقل داده‌ای است؟
- آیا Resource Identity یا User Data ممکن است حساس باشد؟
- چگونه Audit rate-limit و tamper-resistance می‌شود؟

### NQ-01.8 — Cross-Domain Authorization
- چگونه Receiver اختیار Resource دریافتی را اعتبارسنجی می‌کند؟
- آیا Capability همیشه با یک Transfer Token به Handle محلی تبدیل می‌شود؟
- آیا Authority از Sender به Receiver منتقل می‌شود یا Delegated می‌شود؟

---

# NQ-02 — Process, Domain and Thread Contracts

### NQ-02.1 — Process Identity and Instance Generation
- Process ID چه Scope و Generation دارد؟
- آیا Process Identity پس از Exit قابل reuse است؟
- Debugger/Service Supervisor چگونه Instance جدید را از قبلی جدا می‌کند؟

### NQ-02.2 — Process Creation Transaction
- مراحل Allocate, Initialize, Load, Validate, Attach Domain, Create Thread و Publish چیست؟
- نقطه‌ی Commit کجاست؟
- چه منابعی در Failure Rollback می‌شوند و کدام‌ها ممکن است Quarantine شوند؟

### NQ-02.3 — Thread Startup
- Thread چه زمانی قابل Schedule شدن است؟
- Stack، TLS، Register Context و Capability Domain چه زمانی معتبر می‌شوند؟
- آیا Thread قبل از Ready شدن Process قابل اجراست؟

### NQ-02.4 — Thread Exit
- Thread Exit چه Cleanupهایی را خودش انجام می‌دهد؟
- چه منابعی توسط Thread Manager و چه مواردی توسط Owner Resource پاک می‌شوند؟
- چگونه Thread Join با Thread Object lifetime جدا می‌شود؟

### NQ-02.5 — Process Exit and Orphaned Resources
- چه Resourceهایی به Process وابسته‌اند و چه Resourceهایی مستقل‌اند؟
- آیا Process Exit به‌صورت synchronous یا asynchronous گزارش می‌شود؟
- وضعیت Cleanup ناقص چگونه به Supervisor گزارش می‌شود؟

### NQ-02.6 — Domain Closing
- آیا Domain ابتدا admission را می‌بندد و بعد In-flight operationها را Drain می‌کند؟
- Capabilityهای مشتق‌شده چه زمانی بی‌اعتبار می‌شوند؟
- اگر Resourceهای delegated هنوز فعال‌اند چه رخ می‌دهد؟

### NQ-02.7 — Thread Blocking and Wakeup
- Wait Queue متعلق به کدام Subsystem است؟
- Wakeup هم‌زمان با Timeout یا Cancellation چگونه حل می‌شود؟
- چگونه از lost wakeup جلوگیری می‌شود؟

### NQ-02.8 — Kernel Worker Model
- Kernel Workerها Domain/Capability model جدا دارند؟
- آیا Kernel Thread می‌تواند به Resourceهای User دسترسی داشته باشد و با چه Tokenی؟
- چگونه privilege leakage بین Kernel Workerها جلوگیری می‌شود؟

---

# NQ-03 — Memory Manager and Virtual Memory

### NQ-03.1 — Physical Frame Ownership
- Frame allocation مالکیت را به چه موجودیتی می‌دهد؟
- آیا Allocator مالک Resource است یا صرفاً مدیریت free list را انجام می‌دهد؟
- Frame transfer چگونه ثبت می‌شود؟

### NQ-03.2 — Address Space Construction
- Address Space از چه مرحله‌ای معتبر است؟
- Kernel mappingها چگونه مشترک یا مستقل‌اند؟
- User range و Kernel range چه Invariantهایی دارند؟

### NQ-03.3 — Mapping Object Contract
- Mapping یک Resource مستقل است یا رکوردی متعلق به Address Space؟
- Mapping removal چگونه با Frame lifetime هماهنگ می‌شود؟
- چند Mapping از یک Frame چه شمارنده/Reference semantics دارند؟

### NQ-03.4 — Page Fault Classification
- Not-present، protection fault، COW، stack growth و invalid access چگونه تفکیک می‌شوند؟
- کدام Fault قابل Resolve است و کدام Process را Terminate می‌کند؟
- Fault handler در چه Contextی اجرا می‌شود؟

### NQ-03.5 — Copy-on-Write
- COW برای Process creation، Shared Memory و File Mapping لازم است؟
- Copy race و refcount transition چگونه حل می‌شوند؟
- COW fault در فشار حافظه چه نتیجه‌ای دارد؟

### NQ-03.6 — Memory Pressure
- Low-memory threshold چگونه تعیین می‌شود؟
- کدام Allocationها reserve اضطراری دارند؟
- آیا Kernel می‌تواند User Service را برای reclaim درخواست کند؟
- اگر Userspace policy service پاسخ ندهد چه می‌شود؟

### NQ-03.7 — Kernel Heap and Allocation Failure
- کدام مسیرها باید fallible allocation داشته باشند؟
- کدام مسیرهای Interrupt/Boot حق تخصیص ندارند؟
- آیا allocator recursion و emergency reserve نیاز است؟

### NQ-03.8 — Guard Pages and Stack Growth
- Kernel/User stack چه guard و maximum size دارد؟
- Stack growth خودکار است یا صریح؟
- Overflow و recursion exhaustion چگونه مهار می‌شود؟

### NQ-03.9 — Memory Mapping API
- Map/Unmap/Protect/Share چه عملیات‌های مجزا هستند؟
- آیا Permission transition نیازمند quiescence است؟
- چه کسی mapping metadata را مالک است؟

### NQ-03.10 — Memory Reclamation
- کدام referenceها باید صفر شوند؟
- TLB invalidation و IOMMU invalidation چه وابستگی دارند؟
- آیا Reclaim چندمرحله‌ای و asynchronous است؟

---

# NQ-04 — IPC and Synchronization

### NQ-04.1 — Channel Topology
- Channel point-to-point است یا multi-peer؟
- Endpointها یک‌به‌یک‌اند یا هر سمت چند Client دارد؟
- آیا Control/Data channel جدا لازم است؟

### NQ-04.2 — Message Framing
- Message length، alignment، version و maximum size چیست؟
- آیا scatter/gather پشتیبانی می‌شود؟
- چگونه malformed message بدون Crash سرویس رد می‌شود؟

### NQ-04.3 — Shared Memory Transfer
- چه زمانی برای payload بزرگ Shared Memory از Copy بهتر است؟
- Ownership و permission بعد از transfer چیست؟
- چه کسی مسئول Unmap و Reclaim است؟

### NQ-04.4 — Notification Semantics
- Notification level-triggered است یا edge-triggered؟
- آیا coalescing مجاز است؟
- چگونه از lost notification جلوگیری می‌شود؟

### NQ-04.5 — Wait and Timeout
- Timeout بر اساس Monotonic Clock است؟
- Cancel و Wakeup race چگونه resolve می‌شود؟
- آیا Wait قابل interruption است؟

### NQ-04.6 — Deadlock Avoidance
- آیا IPC synchronous call مجاز است؟
- چه قواعدی برای callback/reentrancy لازم است؟
- آیا dependency graph یا timeout policy کفایت می‌کند؟

### NQ-04.7 — Backpressure Fairness
- Queue limit per Channel، Sender یا Domain است؟
- آیا یک Sender می‌تواند ظرفیت سایرین را مصرف کند؟
- Fair scheduling پیام‌ها چگونه انجام می‌شود؟

### NQ-04.8 — Peer Failure
- Peer crash چه اثری بر queued/in-flight messageها دارد؟
- Client چگونه PeerLost را از Timeout تشخیص می‌دهد؟
- چه metadataای برای reconnect لازم است؟

---

# NQ-05 — I/O and Driver Framework

### NQ-05.1 — I/O Request Ownership
- Request را Client، I/O Manager یا Device Subsystem مالک است؟
- Request ownership در Accept/Submit چه زمانی منتقل می‌شود؟
- آیا Request بعد از Client exit می‌تواند باقی بماند؟

### NQ-05.2 — Completion Delivery
- Completion به Queue، Event، Callback یا Waitable Object تحویل می‌شود؟
- اگر گیرنده Crash کند، Completion کجا باقی می‌ماند؟
- آیا completion port abstraction لازم است؟

### NQ-05.3 — Cancellation Contract by Device Class
- Storage، Network، USB و GPU هرکدام چه Cancel guarantee دارند؟
- کدام عملیات Cancelable نیستند؟
- Partial completion چطور گزارش می‌شود؟

### NQ-05.4 — Driver Isolation
- Driver process چه منابعی می‌گیرد؟
- Interrupt delivery و DMA authority چطور محدود می‌شوند؟
- Device reset permission از کجا می‌آید؟

### NQ-05.5 — Driver Versioning
- Driver Contract چگونه versioned می‌شود؟
- آیا backward compatibility برای Device Subsystem لازم است؟
- Capability negotiation در زمان bind چگونه انجام می‌شود؟

### NQ-05.6 — Hotplug and Removal
- Removal event چه زمانی قطعی است؟
- Clientهای فعال چگونه notified می‌شوند؟
- Device instance generation و stale handle چگونه کنترل می‌شود؟

### NQ-05.7 — Driver Crash Recovery
- چه Driverهایی restartable هستند؟
- State restoration را Driver انجام می‌دهد یا Device Subsystem؟
- چه زمانی Reset سخت‌افزار ضروری/ممنوع است؟

---

# NQ-06 — Boot, Platform and Interrupts

### NQ-06.1 — Boot Memory Handoff
- Bootloader memory بعد از چه زمانی قابل reclaim است؟
- کدام ساختارها باید کپی شوند؟
- Kernel image/stack/boot info چه زمانی immutable می‌شوند؟

### NQ-06.2 — CPU Feature Policy
- Required، optional و forbidden CPU features کدام‌اند؟
- Feature negotiation در چند CPU آینده چگونه می‌شود؟
- Boot روی CPU ناقص چه نتیجه‌ای دارد؟

### NQ-06.3 — Platform Discovery
- ACPI Table parsing در Kernel یا Userspace است؟
- کدام بخش‌های ACPI نیازمند دسترسی privileged هستند؟
- چگونه Parser آسیب‌پذیر از Kernel TCB خارج می‌شود؟

### NQ-06.4 — Interrupt Routing
- Vector allocation چه مالکیتی دارد؟
- Interrupt affinity و sharing policy چیست؟
- چگونه interrupt storm مهار می‌شود؟

### NQ-06.5 — Timer and Timekeeping
- Scheduler timer با high-resolution timer چه رابطه‌ای دارد؟
- Clocksource failover چگونه انجام می‌شود؟
- Sleep/wakeup و wall clock چه semantics دارند؟

### NQ-06.6 — Early Console
- Early logging از کدام device/transport استفاده می‌کند؟
- آیا log path در panic/interrupt امن است؟
- چه زمانی به Console Service منتقل می‌شود؟

---

# NQ-07 — Storage, Network and Desktop Services

### NQ-07.1 — Storage Stack Boundary
- Block Request، Volume، Partition و Filesystem کدام Serviceها را دارند؟
- Cache policy کجا قرار می‌گیرد؟
- Flush/Barrier semantics چگونه end-to-end حفظ می‌شود؟

### NQ-07.2 — Filesystem First Slice
- اولین filesystem read-only باشد یا writable محدود؟
- چه عملیات‌های file لازم‌اند؟
- Crash consistency معیار پذیرش چیست؟

### NQ-07.3 — Network Buffer Ownership
- Packet Buffer در Driver، Network Service یا Socket Client متعلق به کدام است؟
- Zero-copy transfer چگونه lifetime را مدیریت می‌کند؟
- DMA و shared buffer چه محدودیت‌هایی دارند؟

### NQ-07.4 — Network Isolation
- Socket/Endpoint به Domain چگونه اعطا می‌شود؟
- Network policy و per-app permission کجا enforce می‌شود؟
- DNS و name resolution در کدام سرویس است؟

### NQ-07.5 — Display and Compositor
- Display ownership و modeset authority چیست؟
- Surface Buffer grant و revoke چگونه انجام می‌شود؟
- Secure desktop/credential surface چگونه از App جدا می‌شود؟

### NQ-07.6 — GPU Execution
- Command submission validation کجا انجام می‌شود؟
- GPU context و memory residency چه lifecycle دارند؟
- GPU hang/reset چه اثری بر Clientها دارد؟

### NQ-07.7 — Audio Graph
- Audio Engine چه Clock و Scheduling modelی دارد؟
- Clientها چه Buffer/Device capability می‌گیرند؟
- Latency و underrun چه معیارهایی دارند؟

### NQ-07.8 — Input Routing
- Keyboard/Pointer focus چه کسی تعیین می‌کند؟
- Global hotkey و secure attention sequence چگونه محافظت می‌شود؟
- Input injection و remote input چه سطح اعتمادی دارند؟

---

# NQ-08 — Supervisor, Identity and Application Model

### NQ-08.1 — Boot Service Graph
- Boot-critical serviceها چگونه تعریف می‌شوند؟
- Service startup dependency cycle چگونه مدیریت می‌شود؟
- Degraded boot چه حالت‌هایی دارد؟

### NQ-08.2 — Service Restart
- Restart backoff و crash-loop policy چیست؟
- Service identity در restart ثابت است یا instance جدید؟
- Client reconnection چه وقت safe است؟

### NQ-08.3 — User and Session Identity
- User identity از credential تا Execution Domain چگونه جریان دارد؟
- Session boundary چیست؟
- Logout و fast-user-switching چه اثری دارند؟

### NQ-08.4 — Application Manifest
- Manifest چه اطلاعاتی درباره‌ی executable، dependency، capability request و version دارد؟
- Manifest signed است؟
- Unknown permission چگونه رفتار می‌شود؟

### NQ-08.5 — Capability Grant UX
- کاربر چگونه grant حساس را تأیید/رد می‌کند؟
- Grant دائمی، session-only یا one-shot داریم؟
- Revocation از UI چگونه به Kernel/Service می‌رسد؟

### NQ-08.6 — Package Update
- Atomic update برای Appها چگونه انجام می‌شود؟
- Running process روی نسخه‌ی قدیمی می‌ماند یا restart می‌شود؟
- Rollback data compatibility چگونه تضمین می‌شود؟

---

# NQ-09 — ABI, Runtime and Compatibility

### NQ-09.1 — ABI Layering
- Kernel ABI، Execution ABI، IPC Protocol و Runtime API دقیقاً کجا جدا می‌شوند؟
- چه قراردادهایی داخلی‌اند؟
- چگونه version negotiation انجام می‌شود؟

### NQ-09.2 — Syscall Calling Convention
- Register assignment، argument count، return convention و error convention چیست؟
- Struct versioning و size fields چگونه طراحی می‌شوند؟
- Unknown flags چه نتیجه‌ای دارند؟

### NQ-09.3 — Userspace Runtime
- Runtime مسئول startup، TLS، allocator، thread bootstrap و syscall wrappers چیست؟
- آیا چند Runtime می‌توانند روی یک Kernel ABI باشند؟
- چه چیزی به POSIX compatibility layer تعلق دارد؟

### NQ-09.4 — Dynamic Linking
- آیا dynamic linker در First GA لازم است؟
- Relocation و library identity چگونه امن می‌شوند؟
- Library update با process lifetime چه رابطه‌ای دارد؟

### NQ-09.5 — Compatibility Promise
- کدام ABIها برای Third-party developers تضمین می‌شوند؟
- Deprecation period چقدر است؟
- آیا compatibility layer versioned مستقل دارد؟

---

# NQ-10 — Security, Recovery and Product Quality

### NQ-10.1 — Threat Model Review
- Attacker capability، assets، trust boundary و assumptions برای هر Release چیست؟
- چه چیزهایی صریحاً خارج از تضمین‌اند؟
- Threat model چه زمانی بازبینی می‌شود؟

### NQ-10.2 — Secure Boot and Supply Chain
- Build provenance، signing key، release artifact و update metadata چگونه اعتماد می‌شوند؟
- Developer build و release build چه تفاوتی دارند؟
- Key compromise چه Recoveryای دارد؟

### NQ-10.3 — Audit and Privacy
- کدام تصمیم‌های امنیتی باید قابل بازسازی باشند؟
- logها چه داده‌ای را حذف یا pseudonymize می‌کنند؟
- retention و export permission چیست؟

### NQ-10.4 — Crash Recovery
- Kernel panic، service crash، driver crash و device failure چه recovery classهایی دارند؟
- چه stateای persistent است؟
- چگونه crash loop و recovery loop محدود می‌شود؟

### NQ-10.5 — Resource Exhaustion
- هر Subsystem چه budget و admission controlی دارد؟
- چگونه fairness بین Clientها برقرار می‌شود؟
- Emergency reserve چه مواردی را پوشش می‌دهد؟

### NQ-10.6 — Testability
- کدام قراردادها باید با model-based/property tests پوشش داده شوند؟
- کدام Raceها نیازمند deterministic scheduler/fault injection هستند؟
- چه معیارهایی مانع merge یا release می‌شوند؟

### NQ-10.7 — Desktop Acceptance
- Login، Session، App launch، windowing، input، display، audio، network و storage چه acceptance criteria دارند؟
- کدام Feature برای اولین Demo و کدام برای GA است؟
- Accessibility و recovery در چه سطحی الزامی‌اند؟

---

# NQ-11 — Vertical Slice and Milestone Definition

### NQ-11.1 — Minimum End-to-End Slice
- آیا First Slice شامل Kernel، یک User Service، IPC، Capability و Process exit است؟
- آیا Device/Storage لازم است یا Virtual Resource کافی است؟
- چه سناریوی Failure باید حتماً در Demo باشد؟

### NQ-11.2 — Authority Demonstration
- چگونه ثابت می‌کنیم Handle بدون Capability کافی نیست؟
- چگونه Delegation محدود و Denial تست می‌شود؟
- چگونه stale handle و revoked capability رد می‌شوند؟

### NQ-11.3 — Lifecycle Demonstration
- چه سناریویی نشان می‌دهد Child Resource از Parent زنده می‌ماند؟
- چه سناریویی Quarantine را نشان می‌دهد؟
- چه شواهدی Reclamation را امن اعلام می‌کنند؟

### NQ-11.4 — IPC Demonstration
- چه پیام‌رسانی bounded و async است؟
- چگونه Queue full، Peer crash و cancellation آزمایش می‌شوند؟
- چه Completion semantics نشان داده می‌شود؟

### NQ-11.5 — Observability Demonstration
- چه رویدادهایی در Trace دیده می‌شوند؟
- چگونه می‌توان request را از submission تا completion دنبال کرد؟
- چه چیزی در failure report قابل مشاهده است؟

### NQ-11.6 — Release Gate
- چه تست‌هایی برای Initial Boot، First Slice، Developer Preview و GA اجباری‌اند؟
- چه Known Issuesهایی قابل قبول‌اند؟
- چه Failureهایی Release blocker هستند؟

---

# NQ-12 — تصمیم‌گیری و مدیریت پیچیدگی

### NQ-12.1 — ADR Threshold
- کدام تصمیم‌ها ADR می‌خواهند و کدام Design Note؟
- آیا تصمیمی که یک Subsystem را تغییر می‌دهد نیاز به ADR سطح کل سیستم دارد؟
- چگونه duplicate ADR جلوگیری می‌شود؟

### NQ-12.2 — Contract Ownership
- هر Contract چه مالک فنی دارد؟
- چه کسی compatibility review انجام می‌دهد؟
- چه زمانی Contract version bump می‌خورد؟

### NQ-12.3 — Complexity Budget
- چه شواهدی برای افزودن Global Manager، Universal Object یا generic framework لازم است؟
- چگونه هزینه‌ی abstraction ثبت می‌شود؟
- چه معیارهایی باعث حذف abstraction می‌شوند؟

### NQ-12.4 — Design-to-Test Traceability
- هر Invariant به کدام Test متصل است؟
- چه چیزی در CI enforce می‌شود؟
- آیا Failure Injection برای هر P0 contract اجباری است؟

### NQ-12.5 — Decision Freeze
- چه چیزی باید پیش از Kernel Core freeze شود؟
- چه چیزی تا First Vertical Slice باز می‌ماند؟
- چه چیزی تا GA قابل تغییر است؟

---

## ترتیب پیشنهادی پاسخ‌گویی

1. **NQ-01 تا NQ-04:** اختیار، Process، Memory و IPC؛ وابستگی‌های اصلی امنیت و Lifetime.
2. **NQ-05 تا NQ-06:** I/O، Driver، Boot و Interrupt.
3. **NQ-08 و NQ-09:** Supervisor، User/Session، ABI و Runtime.
4. **NQ-07 و NQ-10:** سرویس‌های Desktop و Security/Recovery.
5. **NQ-11 و NQ-12:** Vertical Slice، Release Gate و Governance.

## شرط پایان مرحله

مرحله‌ی پرسش‌های بعدی زمانی آماده‌ی بسته‌شدن است که:
- تمام P0های OPEN-QUESTIONS پاسخ، آزمایش یا تصمیم Deferred روشن داشته باشند.
- NQ-01 تا NQ-06 به Contract Draft قابل بازبینی تبدیل شده باشند.
- برای هر تصمیم، ADR یا Design Note مناسب انتخاب شده باشد.
- هیچ پاسخ پیشنهادی به‌صورت ناخواسته Accepted معرفی نشده باشد.
- هیچ Implementation صرفاً بر اساس تکمیل پرسش‌نامه آغاز نشده باشد.


---

# پاسخ‌های تصمیم‌گیری‌شده برای NQ-01 تا NQ-12

> **وضعیت:** تصمیم‌های معماری پیشنهادی برای ادامه‌ی طراحی؛ پس از ثبت در Contractهای مربوط، مبنای طراحی می‌شوند. این بخش ADR-01 تا ADR-28 را تغییر نمی‌دهد.
>
> **اصل تصمیم‌گیری:** کوچک‌ترین مکانیزمی انتخاب می‌شود که Invariant امنیتی و Lifecycle را حفظ کند. قابلیت عمومی بدون نیاز اثبات‌شده اضافه نمی‌شود. موارد وابسته به سخت‌افزار با Contract ثابت و Adapter وابسته به Platform حل می‌شوند.

## NQ-01 — Kernel Object/Handle/Capability Contracts

### NQ-01.1 — Handle Table Ownership
- هر Execution Domain یک Handle Table اصلی دارد؛ Handle Table به Process یا Thread تعلق ندارد.
- Domain در صورت نیاز می‌تواند Tableهای فرعیِ محدود و دارای Scope داشته باشد، اما نسخه‌ی اول فقط یک Table اصلی دارد.
- بستن Domain ابتدا Admission را می‌بندد، سپس عملیات Lookup/Use را Drain می‌کند و بعد Table را آزاد می‌کند.
- **تصمیم:** یک Table اصلی برای هر Domain؛ چند Table و Namespaceهای جدا Deferred.
- **مالک:** Handle Manager / Execution Domain Manager.
- **آزمون پذیرش:** Handle یک Domain در Domain دیگر معتبر نباشد؛ Closing مانع Lookup جدید شود.

### NQ-01.2 — Handle Lookup Atomicity
- Lookup یک Operation Reference موقت یا Lease داخلی می‌گیرد که تا پایان عملیات، شیء را از Reclamation محافظت می‌کند.
- Close، Handle را فوراً برای Lookupهای جدید نامعتبر می‌کند؛ عملیات قبلاً پذیرفته‌شده طبق قرارداد Resource ادامه می‌یابد.
- Slot reuse فقط پس از پایان Operation Referenceها و افزایش Generation انجام می‌شود.
- **تصمیم:** Close دو مرحله‌ای: invalidate برای استفاده‌ی جدید، سپس reclaim پس از quiescence.
- **آزمون پذیرش:** Race میان Lookup/Close/Reuse هرگز Handle قدیمی را به Resource جدید متصل نکند.

### NQ-01.3 — Capability Validation Point
- Authority هنگام ورود عملیات بررسی می‌شود و در نقطه‌ی مصرف حساس نیز هرجا امکان تغییر یا Revoke در فاصله‌ی زمانی وجود دارد دوباره اعتبارسنجی می‌شود.
- عملیات چندمرحله‌ای باید یک Authorization Snapshot محدود به همان عملیات یا Lease قابل ابطال داشته باشد؛ Snapshot به‌تنهایی Resource را زنده نگه نمی‌دارد.
- **تصمیم:** اعتبارسنجی نزدیک به نقطه‌ی اثر؛ عدم اتکا به بررسی ابتدای Syscall برای عملیات طولانی.
- **آزمون پذیرش:** Revoke میان Validate و Commit نتواند اثر غیرمجاز جدیدی ایجاد کند.

### NQ-01.4 — Rights Taxonomy
- Rights پایه‌ی مشترک فقط مفاهیم محدود و عمومی مانند Inspect، Use، Control، Transfer و Revoke را بیان می‌کنند.
- هر Resource Type مجموعه‌ی دقیق و مستقل عملیات مجاز خود را تعریف می‌کند؛ بیت مشترک به معنای Universal Object Interface نیست.
- Control به‌طور پیش‌فرض شامل Read/Write یا Transfer نیست.
- **تصمیم:** Common Rights vocabulary + Resource-specific rights.
- **آزمون پذیرش:** هیچ تبدیل Resource یا API عمومی نتواند Rights بیش‌تری از ورودی اعطا کند.

### NQ-01.5 — Capability Transfer
- انتقال Capability یک عملیات صریح IPC است و Handle خام هرگز منتقل نمی‌شود.
- مقصد Handle محلی تازه می‌گیرد؛ اختیار یا Move می‌شود یا با Derive محدودتر اعطا می‌شود. نوع انتقال باید در درخواست مشخص باشد.
- انتقال در لحظه‌ی Commit پیام/انتقال اتمیک می‌شود؛ پیش از Commit، Capability نزد فرستنده باقی می‌ماند.
- Queue full، Peer closed یا validation failure باید بدون انتقال ناقص، شکست بخورد.
- **تصمیم:** انتقال Move/Derive صریح؛ بدون خام‌کپی Handle.
- **آزمون پذیرش:** شکست قبل از Commit اختیار را در فرستنده حفظ کند؛ موفقیت دقیقاً یک نتیجه‌ی قابل مشاهده داشته باشد.

### NQ-01.6 — Capability Escrow
- Escrow عمومی در Kernel ساخته نمی‌شود.
- فقط Resource Typeهایی که عملیات چندمرحله‌ای انتقال دارند می‌توانند Escrow نوع‌محور در Subsystem مالک تعریف کنند.
- Lifecycle Owner در تمام Escrow نزد مالک قبلی یا Subsystem تعیین‌شده باقی می‌ماند؛ Escrow به‌خودی‌خود مالکیت را تغییر نمی‌دهد.
- **تصمیم:** Escrow فقط در صورت نیاز واقعی و با قرارداد نوع‌محور؛ خارج از First Vertical Slice.
- **آزمون پذیرش:** Crash در هر مرحله به مالکیت یکتا و قابل بازیابی منتهی شود.

### NQ-01.7 — Capability Audit
- Audit رویدادهای Grant، Derive، Transfer، Revoke، Deny و تغییرات حساس را ثبت می‌کند.
- حداقل داده: Event ID، زمان Monotonic، Boot ID، Actor Domain ID، Resource Type/opaque ID، Rights تغییرکرده و نتیجه.
- Payload، کلید، محتوای حافظه و داده‌ی شخصی ثبت نمی‌شود.
- Kernel فقط رویدادهای امنیتی ضروری را به Ring محدود صادر می‌کند؛ نگهداری و جست‌وجو در Userspace است.
- **تصمیم:** Audit حداقلی در Kernel، تحلیل و Retention در Userspace.
- **آزمون پذیرش:** Flood باعث توقف مسیر امنیتی نشود؛ داده‌ی حساس در Trace وجود نداشته باشد.

### NQ-01.8 — Cross-Domain Authorization
- Receiver فقط Capability منتقل‌شده یا مشتق‌شده‌ی جدید را می‌پذیرد؛ اعتماد به نام Sender یا Handle آن کافی نیست.
- Kernel انتقال را Commit می‌کند و در مقصد Handle تازه در Table مقصد می‌سازد.
- انتقال Authority با Delegation فرق دارد: Move اختیار قبلی را حذف می‌کند؛ Derive اختیار محدودشده‌ی جدید می‌سازد.
- **تصمیم:** Kernel-mediated transfer با semantics صریح Move/Derive.
- **آزمون پذیرش:** Sender پس از Move دیگر نتواند از Handle قبلی استفاده کند؛ Receiver فقط Rights اعطاشده را داشته باشد.

## NQ-02 — Process, Domain and Thread Contracts

### NQ-02.1 — Process Identity and Instance Generation
- Process ID یک شناسه‌ی محلی Kernel با Generation است؛ PID به‌تنهایی هویت پایدار یا اختیار نیست.
- Reuse فقط با Generation جدید انجام می‌شود؛ Instance ID سرویس/Process پس از Restart تغییر می‌کند.
- ارجاع پایدار بین Bootها در ABI اولیه پشتیبانی نمی‌شود.
- **تصمیم:** Opaque Process ID + Generation؛ بدون Persistent PID.
- **آزمون پذیرش:** PID کهنه پس از Reuse به Process جدید resolve نشود.

### NQ-02.2 — Process Creation Transaction
- مراحل: Reserve، ساخت Process/Domain/Address Space، نصب Capabilityهای اولیه، Load Image، ساخت Thread، Validate و Publish.
- نقطه‌ی Commit، Publish به‌عنوان Ready است؛ Thread پیش از آن قابل Schedule نیست.
- Rollback به ترتیب معکوس انجام می‌شود؛ هر Resource با quiescence نامعلوم Quarantine می‌ماند.
- **تصمیم:** ساخت مرحله‌ای با یک Commit نهایی؛ API می‌تواند چند syscall داخلی را پشت Runtime/Loader جمع کند.
- **آزمون پذیرش:** Fault injection در هر مرحله هیچ Process نیمه‌قابل‌مشاهده یا Thread اجراشده ایجاد نکند.

### NQ-02.3 — Thread Startup
- Thread پس از معتبر شدن Kernel Stack، User Stack، Register Context، TLS، Address Space و Domain Binding وارد Ready می‌شود.
- انتشار Thread و قرارگرفتن در Run Queue یک Commit است.
- ورود به Userspace فقط از مسیر کنترل‌شده‌ی معماری انجام می‌شود.
- **تصمیم:** Thread غیرقابل Schedule تا تکمیل همه‌ی پیش‌نیازها.
- **آزمون پذیرش:** هیچ Thread ناقص یا بدون Domain معتبر اجرا نشود.

### NQ-02.4 — Thread Exit
- Thread مسئول آزادسازی منابع خصوصی و قابل آزادسازی خودش است؛ Thread Manager وضعیت Exit و Join را مدیریت می‌کند.
- Stack و Thread Control Block تا پایان آخرین Reference و جمع‌آوری Context نگه داشته می‌شوند.
- Join نتیجه‌ی Exit را مصرف می‌کند، اما مالکیت Resourceهای مستقل را تغییر نمی‌دهد.
- **تصمیم:** Exit و Object Reclamation جدا؛ Join یک بار نتیجه را مصرف می‌کند یا API صریحاً نتیجه‌ی چندبارخواندنی ارائه می‌دهد.
- **آزمون پذیرش:** Join/Exit هم‌زمان بدون Double Free یا Lost Result.

### NQ-02.5 — Process Exit and Orphaned Resources
- Process زمانی Exited است که تمام Threadهای متعلق به آن متوقف، Domain از Admission خارج و منابع اجرایی خصوصی تعیین تکلیف شده باشند.
- انتظار برای DMA یا Resource مستقل شرط Exited نیست.
- Subsystem مالک، منابع باقی‌مانده را تا Quiescence نگه می‌دارد؛ Process Manager فقط وضعیت Cleanup را گزارش می‌کند.
- **تصمیم:** Execution Exit مستقل از Resource Reclamation.
- **آزمون پذیرش:** Kill حین I/O؛ Process Exited شود اما Buffer تا پایان واقعی DMA آزاد نشود.

### NQ-02.6 — Domain Closing
- Domain ابتدا Admission را می‌بندد، Capabilityهای قابل استفاده‌ی جدید را بی‌اعتبار می‌کند، عملیات In-flight را طبق قرارداد Drain/Cancel می‌کند و سپس Tableها و منابع خصوصی را می‌بندد.
- Capability منتقل‌شده به Domain دیگر فقط طبق رابطه‌ی Revoke/Delegation خود تعیین تکلیف می‌شود.
- Closing با Timeout به معنی Reclaimed نیست.
- **تصمیم:** Closing دو مرحله‌ای و غیرهم‌زمان؛ Domain تا تکمیل ایمنی قابل Reclaim نیست.
- **آزمون پذیرش:** پس از Closing هیچ عملیات جدیدی پذیرفته نشود؛ عملیات نامعلوم باعث Quarantine شود.

### NQ-02.7 — Thread Blocking and Wakeup
- Wait Queue متعلق به Subsystem صاحب شرط است؛ Scheduler فقط primitive Block/Wake را فراهم می‌کند.
- ثبت Wait و بررسی شرط باید با یک پروتکل اتمیک انجام شود تا Lost Wakeup رخ ندهد.
- Timeout، Cancel و Signal با یک نتیجه‌ی نهایی واحد و قابل تشخیص Resolve می‌شوند.
- **تصمیم:** Wait Queue نوع‌محور + Scheduler primitives؛ بدون Global Wait Manager.
- **آزمون پذیرش:** Stress و Model Test برای Wake-before-block، Timeout race و Cancel race.

### NQ-02.8 — Kernel Worker Model
- Kernel Worker Threadها Domain اجرایی Kernel دارند و به‌صورت پیش‌فرض Capabilityهای User را به ارث نمی‌برند.
- دسترسی موقت به داده‌ی User فقط از طریق Request/Operation Context معتبر، Pin/Copy کنترل‌شده و مدت محدود انجام می‌شود.
- Workerها نباید با حفظ Pointer خام User پس از پایان Request ادامه دهند.
- **تصمیم:** Kernel Worker با اختیار حداقلی و Context صریح؛ بدون ارث‌بری خودکار Authority.
- **آزمون پذیرش:** Worker پس از پایان Request نتواند به Buffer یا Capability منقضی‌شده دسترسی داشته باشد.

## NQ-03 — Memory Manager and Virtual Memory

### NQ-03.1 — Physical Frame Ownership
- Frame یک Resource با Identity و State متعلق به Physical Memory Subsystem است.
- Allocator ساختار تخصیص را مدیریت می‌کند، اما مفهوم مالکیت و انتقال در قرارداد Frame/Extent ثبت می‌شود.
- انتقال مالکیت با Mapping یا Reference یکی نیست.
- **تصمیم:** Frame Extent Resource با مالکیت صریح؛ Allocator صرفاً مکانیزم تخصیص.
- **آزمون پذیرش:** آزادسازی Frame دارای Mapping/Pin فعال رد شود.

### NQ-03.2 — Address Space Construction
- Address Space تا تکمیل Root، Kernel Mappingهای لازم، Metadata و Permission Validation در حالت Building می‌ماند.
- Kernel Mappingهای مشترک از Template کنترل‌شده ساخته می‌شوند؛ User Rangeها مستقل و با مرز روشن هستند.
- Kernel Address Space هرگز از طریق API عادی User قابل تغییر نیست.
- **تصمیم:** Build-then-publish؛ Kernel half immutable از منظر User.
- **آزمون پذیرش:** تلاش برای Map/Protect در Kernel range رد شود؛ Address Space ناقص اجرا نشود.

### NQ-03.3 — Mapping Object Contract
- Mapping یک Resource مستقل عمومی نیست؛ در نسخه‌ی اول رکوردی با هویت/Generation متعلق به Address Space و Memory Manager است.
- Frame lifetime مستقل از Mapping است و می‌تواند چند Mapping داشته باشد.
- Unmap ابتدا دسترسی را حذف و TLB را invalidate می‌کند؛ سپس Reference Mapping آزاد می‌شود.
- **تصمیم:** Mapping metadata تحت مالکیت Address Space؛ Resource مستقل فقط اگر نیاز واقعی به Grant/Revocation مشترک پدید آید.
- **آزمون پذیرش:** چند Mapping از یک Frame؛ حذف یکی نباید دیگری را خراب کند.

### NQ-03.4 — Page Fault Classification
- Faultها به NotPresent، Protection، COW، StackGuard/Overflow و KernelInvariant دسته‌بندی می‌شوند.
- فقط Faultهایی که قرارداد Mapping آن‌ها را مجاز می‌داند قابل Resolve هستند؛ User protection fault به Process Error منتهی می‌شود.
- Kernel fault یا ناسازگاری ساختارهای Paging خطای بحرانی Kernel است.
- **تصمیم:** Fault classification نوع‌محور؛ Demand Paging عمومی تا وجود backing store به تعویق می‌افتد.
- **آزمون پذیرش:** هر کلاس Fault نتیجه‌ی مشخص و قابل آزمون داشته باشد.

### NQ-03.5 — Copy-on-Write
- COW برای First Vertical Slice لازم نیست؛ در طراحی آینده برای Process Clone یا File Mapping قابل افزودن است.
- Shared Memory اولیه صریح و با Permission مستقل است، نه COW ضمنی.
- COW باید Refcount/Ownership و شکست تخصیص را اتمیک مدیریت کند.
- **تصمیم:** COW Deferred؛ طراحی فعلی مانع افزودنش نشود.
- **آزمون پذیرش:** پیش از فعال‌سازی، تست Race، low-memory و permission transition الزامی.

### NQ-03.6 — Memory Pressure
- Kernel اعمال Limit و جلوگیری از تخصیص نامعتبر را انجام می‌دهد؛ Reclaim policy سطح سیستم در Userspace می‌ماند.
- Reserve اضطراری فقط برای مسیرهای حیاتی Kernel مانند teardown، logging حداقلی و recovery تعریف می‌شود.
- Kernel به User Service درخواست reclaim می‌دهد اما برای آزادسازی امن Resource به پاسخ نامطمئن تکیه نمی‌کند.
- **تصمیم:** Kernel safety reserve کوچک و ثابت؛ Memory Pressure Manager در Userspace بعداً.
- **آزمون پذیرش:** Exhaustion نباید مسیر آزادسازی و ثبت خطای حیاتی را از کار بیندازد.

### NQ-03.7 — Kernel Heap and Allocation Failure
- Allocation به‌طور پیش‌فرض fallible است؛ مسیرهای Boot، Interrupt و teardown محدودیت‌های صریح دارند.
- Allocation در ISR ممنوع است مگر primitive خاص ثابت‌ظرفیت با اثبات زمان/هم‌زمانی.
- Allocator recursion با جداکردن metadata path و reserve کنترل می‌شود؛ OOM نباید به UB منجر شود.
- **تصمیم:** Fallible allocation، no allocation in hard interrupt path.
- **آزمون پذیرش:** Fault injection تخصیص در هر مسیر؛ بدون panic ناخواسته یا leak.

### NQ-03.8 — Guard Pages and Stack Growth
- Kernel و User Stack دارای Guard Page و سقف اندازه‌اند.
- Stack Growth در نسخه‌ی اول فقط در صورت نیاز صریح و با Fault handler محدود؛ رشد نامحدود یا حدس آدرس مجاز نیست.
- Stack overflow به خاتمه‌ی Thread/Process یا Kernel Fatal بر اساس سطح اعتماد منتهی می‌شود.
- **تصمیم:** Guard ثابت؛ Automatic Growth Deferred.
- **آزمون پذیرش:** تجاوز از Guard هرگز به Mapping مجاور دسترسی ندهد.

### NQ-03.9 — Memory Mapping API
- Map، Unmap و Protect عملیات جدا هستند؛ Share از طریق Shared Memory Resource انجام می‌شود.
- Permission transition به‌صورت W^X-safe انجام می‌شود؛ Writable+Executable هم‌زمان ممنوع.
- Metadata و اعتبارسنجی در Memory Manager؛ Authority در Capability Core.
- **تصمیم:** APIهای صریح و غیرعمومی‌سازی بیش از حد؛ W^X اجباری.
- **آزمون پذیرش:** هیچ مسیر API نتواند صفحه‌ی W+X بسازد.

### NQ-03.10 — Memory Reclamation
- Reclaim چندمرحله‌ای است: بستن Admission، حذف Mapping، TLB invalidation، پایان Pin/Reference، پایان DMA/IOMMU در صورت وجود، سپس آزادسازی Frame.
- هر مرحله مدرک Quiescence مخصوص خود دارد؛ Timeout فقط Busy/Unknown است.
- **تصمیم:** Reclamation asynchronous و type-specific؛ عدم قطعیت مساوی عدم Reuse.
- **آزمون پذیرش:** تزریق شکست در هر مرحله نباید Frame را زودتر از موعد آزاد کند.

## NQ-04 — IPC and Synchronization

### NQ-04.1 — Channel Topology
- Primitive پایه Point-to-Point است؛ چند Client به سرویس از طریق Endpointهای جدا یا Broker Userspace متصل می‌شوند.
- Multi-peer Channel در Kernel ارائه نمی‌شود.
- Control و Data Plane در Protocol می‌توانند Endpoint جدا داشته باشند.
- **تصمیم:** Point-to-point bounded Channel.
- **آزمون پذیرش:** Clientها ظرفیت و Failure یکدیگر را بدون قرارداد مشترک مصرف نکنند.

### NQ-04.2 — Message Framing
- Message دارای Length، Protocol Version، Message Type و حداکثر اندازه‌ی ثابت/قابل مذاکره است.
- Parsing در Receiver انجام می‌شود و تمام Length/Offset/Alignmentها پیش از دسترسی اعتبارسنجی می‌شوند.
- Scatter/Gather و Zero-copy برای نسخه‌ی اول لازم نیست.
- **تصمیم:** Framing نسخه‌دار و bounded؛ payload بزرگ از Shared Memory صریح.
- **آزمون پذیرش:** Fuzz ورودی malformed بدون Kernel/Service crash.

### NQ-04.3 — Shared Memory Transfer
- برای payload بزرگ‌تر از آستانه‌ی اندازه/هزینه، Shared Memory صریح استفاده می‌شود؛ آستانه با Benchmark تعیین می‌شود.
- مالکیت Region، Mapping هر Domain و انتقال Capability مستقل‌اند.
- Unmap در یک Domain، Mapping سایر Domainها را خودکار حذف نمی‌کند مگر Revoke سراسری طبق قرارداد Region.
- **تصمیم:** Copy برای پیام کوچک؛ Shared Memory برای داده‌ی بزرگ و صریح.
- **آزمون پذیرش:** revoke/unmap یک گیرنده دسترسی دیگران را ناخواسته تغییر ندهد.

### NQ-04.4 — Notification Semantics
- Notification پایه Level-triggered است: تا مصرف/تأیید شرط باقی می‌ماند.
- Coalescing مجاز است؛ Notification شمارش رویداد نیست مگر Counter صریح داشته باشد.
- Event state و Queue state باید قابل بازبینی باشند تا lost wakeup رخ ندهد.
- **تصمیم:** Level-triggered + coalescing؛ edge-only ممنوع در Primitive پایه.
- **آزمون پذیرش:** بار زیاد و مصرف دیرهنگام باعث گم‌شدن شرط بیدارباش نشود.

### NQ-04.5 — Wait and Timeout
- تمام Timeoutها بر پایه‌ی Monotonic Clock هستند.
- Wait نتیجه‌ی واحد از میان Signaled، Timeout، Cancelled، PeerLost و Error می‌دهد.
- Wall Clock تغییرپذیر در زمان‌بندی Wait اثر ندارد.
- **تصمیم:** Monotonic absolute deadline در API داخلی؛ relative timeout فقط wrapper.
- **آزمون پذیرش:** تغییر ساعت سیستم Timeout را جلو یا عقب نبرد.

### NQ-04.6 — Deadlock Avoidance
- Synchronous IPC در مسیرهای محدود و بدون callback/reentrancy مجاز است؛ زنجیره‌ی نامحدود RPC ممنوع.
- Kernel IPC primitiveها را فراهم می‌کند، اما Dependency Graph و سیاست timeout در Userspace است.
- Lock هنگام فراخوانی سرویس خارجی نگه داشته نمی‌شود.
- **تصمیم:** Async-first؛ sync wrapper فقط روی مسیرهای امن و bounded.
- **آزمون پذیرش:** تست چرخه‌ی RPC و lock-order؛ هیچ Lock Kernel هنگام انتظار Peer نگه داشته نشود.

### NQ-04.7 — Backpressure Fairness
- Queue limit حداقل در سطح Channel و سهمیه‌ی Sender اعمال می‌شود.
- یک Sender نمی‌تواند تمام ظرفیت مشترک را اشغال کند؛ Reservation برای Control پیام‌های حیاتی محدود و صریح است.
- Scheduler پیام‌ها در نسخه‌ی اول FIFO per-sender است؛ fairness بین Senderها Round-robin در Endpoint.
- **تصمیم:** bounded queues + per-sender quota + round-robin.
- **آزمون پذیرش:** یک Sender پرمصرف سایر Clientها را برای همیشه مسدود نکند.

### NQ-04.8 — Peer Failure
- Peer crash باعث PeerLost برای عملیات تکمیل‌نشده می‌شود؛ پیام پذیرفته‌شده لزوماً اجرا نشده یا Durable نیست.
- Reconnect به Instance Generation جدید Endpoint انجام می‌شود.
- Retry فقط برای عملیات Idempotent یا دارای Request ID و Deduplication Contract.
- **تصمیم:** PeerLost صریح؛ reconnect اتصال جدید، نه احیای Handle قدیمی.
- **آزمون پذیرش:** Crash بین Accept و Completion نتیجه‌ی مبهم را موفق اعلام نکند.

## NQ-05 — I/O and Driver Framework

### NQ-05.1 — I/O Request Ownership
- Client مالک intent است؛ پس از Accept، I/O Subsystem مسئول Lifecycle درخواست می‌شود و Resourceهای ورودی را طبق قرارداد نگه می‌دارد.
- Client Exit درخواست را خودکار آزاد نمی‌کند؛ cancellation طبق Request Contract انجام می‌شود.
- **تصمیم:** مالکیت Request در Accept به Subsystem؛ ownership Buffer جدا.
- **آزمون پذیرش:** Client exit حین I/O موجب use-after-free نشود.

### NQ-05.2 — Completion Delivery
- Completion به Completion Queue/Endpoint محدود تحویل می‌شود؛ Callback مستقیم در Kernel ABI پایه نیست.
- نتیجه تا Ack/Consume یا سیاست Retention محدود نگه داشته می‌شود.
- اگر گیرنده Crash کند، Completion به Instance قدیمی وصل می‌ماند و پس از policy cleanup قابل بازیابی/گزارش است؛ به Instance جدید خودکار تحویل نمی‌شود.
- **تصمیم:** Completion Queue با Request ID؛ no callback ABI.
- **آزمون پذیرش:** Completion گم یا دوبار تحویل‌شده به‌عنوان دو نتیجه‌ی نهایی دیده نشود.

### NQ-05.3 — Cancellation Contract by Device Class
- Storage، Network، USB و GPU هرکدام Cancel Contract خود را دارند؛ یک تضمین عمومی «Cancel فوری» وجود ندارد.
- Cancel قبل از Commit می‌تواند تضمین توقف دهد؛ پس از Commit نتیجه‌ی واقعی یا Partial Completion گزارش می‌شود.
- **تصمیم:** cancellation capability per operation؛ uncancellable operation صریحاً اعلام می‌شود.
- **آزمون پذیرش:** برای هر Driver Class تست Cancel-before/after-commit.

### NQ-05.4 — Driver Isolation
- User Mode Driver پیش‌فرض است؛ Kernel Driver فقط برای نیاز latency/interrupt/platform و با توجیه ثبت‌شده.
- Driver فقط MMIO Range، IRQ، DMA Buffer/Domain و Device Capabilityهای لازم را می‌گیرد.
- Device Reset و DMA authority از Device Subsystem صادر می‌شود، نه از داشتن Handle عمومی.
- **تصمیم:** Least-privilege Driver Domain؛ Kernel Driver در TCB.
- **آزمون پذیرش:** Driver نتواند خارج از Resource Assignment به حافظه/Device دسترسی داشته باشد.

### NQ-05.5 — Driver Versioning
- Driver Contract نسخه‌دار و دارای Feature Negotiation است.
- Version اصلی ناسازگار رد می‌شود؛ Feature اختیاری فقط در صورت توافق دو طرف فعال است.
- Device Protocol در Subsystem می‌ماند و به Contract عمومی تحمیل نمی‌شود.
- **تصمیم:** major/minor contract + feature bits؛ ABI آزمایشی تا تثبیت.
- **آزمون پذیرش:** Driver قدیمی با Feature ناشناخته fail-safe شود.

### NQ-05.6 — Hotplug and Removal
- Removal ابتدا Admission و Submission جدید را متوقف می‌کند، سپس Clientها را مطلع و Requestها را Drain/Cancel می‌کند.
- Instance Generation با هر اتصال مجدد تغییر می‌کند.
- منابع MMIO/IRQ/DMA تا پایان اثبات Quiescence نگه داشته می‌شوند.
- **تصمیم:** Remove = invalidate new access + drain + quiesce + reclaim.
- **آزمون پذیرش:** unplug/virtual removal حین I/O بدون دسترسی به Instance جدید یا آزادسازی زودهنگام.

### NQ-05.7 — Driver Crash Recovery
- Restart Driver فقط برای Driverهایی مجاز است که State آن‌ها قابل بازسازی یا از دست رفتنشان قابل تحمل باشد.
- Device Subsystem مالک تصمیم Reset است؛ Driver جدید Device را به‌عنوان Instance جدید bind می‌کند.
- State سخت‌افزاری نامعلوم به Quarantine/DeviceLost می‌انجامد، نه فرض سالم بودن.
- **تصمیم:** Restart Driver و Device Reset جدا؛ no blind auto-reset.
- **آزمون پذیرش:** Crash Driver در هر مرحله‌ی Request و DMA، Resourceهای نامطمئن را حفظ کند.

## NQ-06 — Boot, Platform and Interrupts

### NQ-06.1 — Boot Memory Handoff
- Boot Memory تا زمانی که Kernel Metadata لازم را Copy/Validate و Rangeهای باقی‌مانده را Reserve نکرده، قابل Reclaim نیست.
- ساختارهای کوچک و ناپایدار Copy می‌شوند؛ Memory Map و Regionهای بزرگ تا پایان مصرف با Lifetime مشخص نگه داشته می‌شوند.
- Kernel Image، Stack و Boot Info پس از Initialization لازم immutable می‌شوند.
- **تصمیم:** explicit ownership handoff per region؛ بدون reclaim یک‌باره‌ی همه‌ی Boot Memory.
- **آزمون پذیرش:** هیچ Range فعال Boot پیش از پایان آخرین Reference آزاد نشود.

### NQ-06.2 — CPU Feature Policy
- x86_64 baseline با NX الزامی؛ ویژگی‌های امنیتی و کارایی مانند SMEP/SMAP، PCID، TSC deadline و AVX اختیاری/Probe شده‌اند.
- Feature ضروریِ نبودشده باعث Boot refusal یا حالت محدودِ صریح می‌شود؛ هرگز silently assumed نیست.
- Featureهای مشترک SMP باید در آینده روی اشتراک قابلیت CPUها محاسبه شوند.
- **تصمیم:** minimal mandatory baseline + runtime feature negotiation؛ فهرست نهایی پس از QEMU/Hardware matrix.
- **آزمون پذیرش:** Boot روی CPU Model فاقد هر Feature اختیاری.

### NQ-06.3 — Platform Discovery
- Parserهای پیچیده‌ی Firmware در مرحله‌ی اول در Kernel باقی می‌مانند فقط اگر دسترسی سخت‌افزاری/Boot نیاز قطعی داشته باشند؛ parsing غیرضروری به Platform Service منتقل می‌شود.
- Kernel حداقل Tableهای لازم برای CPU/Interrupt/Memory را Parse و Validate می‌کند.
- ACPI Tableهای ناشناخته یا اختیاری بدون نیاز مصرف نمی‌شوند.
- **تصمیم:** minimal kernel parsing؛ جداسازی parserهای غیرضروری به Userspace در مرحله‌ی بعد.
- **آزمون پذیرش:** malformed length/checksum/pointer و Tableهای تکراری کنترل شوند.

### NQ-06.4 — Interrupt Routing
- Interrupt Vector در Kernel Architecture Layer تخصیص می‌یابد؛ Device Subsystem درخواست و مالکیت منطقی Source را مدیریت می‌کند.
- Sharing فقط برای Interruptهایی که سخت‌افزار/Protocol اجازه می‌دهد و Handler قادر به تشخیص Source است.
- Interrupt storm با Mask/Rate limit/Quarantine Source کنترل می‌شود.
- **تصمیم:** Vector allocator در Kernel؛ Source ownership در Platform/Device Subsystem.
- **آزمون پذیرش:** IRQ storm نتواند سیستم را بدون محدودیت اشغال کند.

### NQ-06.5 — Timer and Timekeeping
- Monotonic Clock پایه‌ی Scheduler، Timeout و deadline است؛ Wall Clock سرویس جدا و قابل تنظیم است.
- Clocksource از طریق Platform Abstraction انتخاب می‌شود؛ TSC فقط پس از بررسی invariant/synchronization.
- Resolution و Drift با کالیبراسیون و تست اندازه‌گیری می‌شوند، نه تضمین عددی پیش از سخت‌افزار.
- **تصمیم:** Monotonic kernel clock + Userspace wall-clock service.
- **آزمون پذیرش:** تغییر Wall Clock زمان‌بندی را مختل نکند؛ overflow و wrap تست شوند.

### NQ-06.6 — Early Console
- Early Console یک مسیر محدود و polling-based برای Boot/Panic است؛ Driver عمومی و سرویس کامل نیست.
- مسیر آن Allocation، Lockهای پیچیده و IPC ندارد.
- پس از راه‌اندازی Console Service، Logging عادی به Userspace منتقل می‌شود؛ Early Console برای Panic باقی می‌ماند.
- **تصمیم:** serial/debug console first؛ framebuffer early console اختیاری.
- **آزمون پذیرش:** Panic قبل و بعد از Scheduler حداقل Diagnostic قابل مشاهده بدهد.

## NQ-07 — Storage, Network and Desktop Services

### NQ-07.1 — Storage Stack Boundary
- Block Device Driver عملیات Block Request را ارائه می‌دهد؛ Volume/Partition و Filesystem در Userspace Serviceها قرار می‌گیرند.
- Cache policy عمدتاً Filesystem/Storage Service است؛ Kernel فقط Buffer و DMA safety را کنترل می‌کند.
- Flush/Barrier از API تا Device Driver معنای End-to-End و قابل گزارش دارد.
- **تصمیم:** Kernel Block transport محدود؛ Volume/FS Userspace.
- **آزمون پذیرش:** Fault injection در Flush و Device removal.

### NQ-07.2 — Filesystem First Slice
- اولین Filesystem در Vertical Slice Read-only و با ساختار ساده و قابل اعتبارسنجی است؛ نوشتن پایدار به مرحله‌ی بعد.
- عملیات لازم: Open/Read/Enumerate/Close و Metadata حداقلی.
- Writable FS فقط پس از تعریف Crash Consistency و تست قطع برق اضافه می‌شود.
- **تصمیم:** Read-only first; no premature journaling.
- **آزمون پذیرش:** فایل خراب/طول نامعتبر باعث Out-of-bounds یا Kernel crash نشود.

### NQ-07.3 — Network Buffer Ownership
- Packet Buffer ابتدا تحت مالکیت Network Service است؛ Driver Bufferهای DMA را با Grant محدود دریافت می‌کند.
- انتقال بین Driver و Network Service با Buffer Lease و Completion مشخص انجام می‌شود.
- Zero-copy تنها پس از اندازه‌گیری و با قرارداد Pin/Reference/Revocation؛ پیش‌فرض Copy.
- **تصمیم:** copy-first network path؛ zero-copy opt-in آینده.
- **آزمون پذیرش:** Device removal یا Peer crash Buffer فعال را آزاد نکند.

### NQ-07.4 — Network Isolation
- Socket/Endpoint Capability به Domain اعطا می‌شود؛ Network Service Policy per-domain را اعمال می‌کند.
- IP/Transport stack در Userspace Network Service؛ Driver فقط Link/Device.
- DNS یک سرویس Userspace جدا یا زیرسرویس Network است؛ DNS result خودش Authority نیست.
- **تصمیم:** network policy in Userspace, kernel-enforced endpoint capability.
- **آزمون پذیرش:** Domain فاقد Capability نتواند Socket/Endpoint باز کند.

### NQ-07.5 — Display and Compositor
- Display Device و modeset تحت اختیار Display Service/Compositor است؛ Kernel فقط Driver/Memory/Interrupt mechanism.
- Appها Surface Capability محدود دریافت می‌کنند، نه دسترسی مستقیم به Display Device.
- Secure UI Surface از Appها جدا و غیرقابل پوشاندن توسط Overlay عادی است.
- **تصمیم:** single system compositor owns display; per-client surfaces.
- **آزمون پذیرش:** App نتواند Surface یا Input متعلق به App دیگر را بخواند/تصاحب کند.

### NQ-07.6 — GPU Execution
- GPU command validation در GPU Service/Driver با مرزهای Kernel برای DMA/IOMMU و Resource mapping انجام می‌شود.
- GPU Context و Buffer residency lifecycle مستقل دارند.
- GPU hang باعث DeviceLost/ContextLost می‌شود؛ Reset تنها با Device Subsystem و اثبات ایمنی.
- **تصمیم:** GPU execution Userspace service where feasible; no direct untrusted MMIO.
- **آزمون پذیرش:** GPU reset مجازی، Contextهای از دست‌رفته را صریح اعلام کند و Buffer نامعلوم Quarantine بماند.

### NQ-07.7 — Audio Graph
- Audio Service مالک Graph، Routing و Mixing است؛ Driver فقط Device I/O.
- Audio Clock از Device Clock یا Clock Synchronization لایه‌ی Audio می‌آید؛ Latency هدف پس از Baseline measurement تعیین می‌شود.
- Clientها Stream Capability و Bufferهای محدود می‌گیرند؛ ضبط/پخش نیازمند Permission روشن است.
- **تصمیم:** Userspace Audio Engine؛ no hard real-time promise in first slice.
- **آزمون پذیرش:** underrun، hotplug و service restart بدون فساد Memory.

### NQ-07.8 — Input Routing
- Input Service رویداد خام را دریافت می‌کند؛ Compositor/Session Manager Focus را تعیین می‌کنند.
- Secure Attention و Credential Input فقط از مسیر trusted UI/Compositor عبور می‌کند.
- Input injection نیازمند Capability مجزا و قابل Audit است.
- **تصمیم:** focus policy in Compositor; raw input isolated service.
- **آزمون پذیرش:** App عادی نتواند input سراسری را شنود یا تزریق کند.

## NQ-08 — Supervisor, Identity and Application Model

### NQ-08.1 — Boot Service Graph
- Boot-critical services در Manifest/Boot Plan نسخه‌دار تعریف می‌شوند؛ ترتیب با Dependency Graph محاسبه می‌شود.
- چرخه‌ی Hard Dependency خطای Configuration است؛ Soft Dependency با Degraded Mode ادامه می‌یابد.
- Boot تا رسیدن به حداقل Core Services مرحله‌ای است؛ Desktop Services بعداً بالا می‌آیند.
- **تصمیم:** explicit DAG + hard/soft dependency.
- **آزمون پذیرش:** چرخه تشخیص داده شود؛ شکست سرویس اختیاری مانع Boot پایه نشود.

### NQ-08.2 — Service Restart
- Supervisor برای Crashهای تکراری Backoff و Crash-loop limit دارد.
- Service Logical Identity پایدار است، اما هر Process Instance Generation جدید می‌گیرد.
- Clientها باید PeerLost دریافت کنند و دوباره Discovery/Authorization انجام دهند؛ Handle قدیمی معتبر نمی‌شود.
- **تصمیم:** stable service name + ephemeral instance ID.
- **آزمون پذیرش:** Restart سرویس هیچ Handle قدیمی را به Instance جدید متصل نکند.

### NQ-08.3 — User and Session Identity
- User و Session در Userspace Identity Service معنا دارند؛ Kernel فقط Domain و Capability را enforce می‌کند.
- یک User می‌تواند چند Session داشته باشد؛ Sessionها Domainهای جدا و سیاست‌های جدا دارند.
- Logout طبق Policy، Domainهای Session را می‌بندد و Capabilityهای وابسته را Revoke می‌کند؛ منابع مستقل منتقل‌شده فقط طبق قرارداد خود باقی می‌مانند.
- **تصمیم:** User/Session Userspace; Kernel identity-agnostic beyond Domain/Capability.
- **آزمون پذیرش:** Logout یک Session به Session دیگر دسترسی یا Resource منتقل نکند.

### NQ-08.4 — Application Manifest
- Manifest شامل executable identity/hash، نسخه، dependencies، requested capabilities، resource limits و entry pointهای سرویس است.
- Manifest امضای بسته را توصیف می‌کند اما به‌تنهایی مجوز دسترسی نیست.
- Permission ناشناخته رد یا غیرفعال می‌شود؛ درخواست Capability در زمان اجرا و Policy-mediated است.
- **تصمیم:** declarative signed manifest; install != grant.
- **آزمون پذیرش:** تغییر Manifest یا درخواست Permission ناشناخته بدون تأیید پذیرفته نشود.

### NQ-08.5 — Capability Grant UX
- Grant حساس در Authorization Service مورد اعتماد و با نمایش نام/منبع/دامنه/مدت درخواست می‌شود.
- Scopeها: one-shot، session، persistent؛ persistent فقط برای Capabilityهایی که Resource Contract اجازه می‌دهد.
- Revoke UI درخواست به Service/Kernel می‌دهد؛ UI موفقیت را تا تأیید Revoke اعلام نمی‌کند.
- **تصمیم:** least-privilege grants; persistent opt-in and auditable.
- **آزمون پذیرش:** کاربر بتواند Grant را مشاهده و Revoke کند؛ Revoke ناقص صادقانه گزارش شود.

### NQ-08.6 — Package Update
- Package نصب‌شده immutable و نسخه‌دار است؛ Update با Stage و Verify و Atomic Switch انجام می‌شود.
- Process در حال اجرا می‌تواند روی نسخه‌ی قبلی تا Exit بماند؛ Restart کنترل‌شده برای نسخه‌ی جدید.
- Rollback کد تضمین می‌شود؛ داده فقط با Migration دوطرفه یا Backup/Recovery contract.
- **تصمیم:** staged atomic package activation; data rollback not assumed.
- **آزمون پذیرش:** قطع برق در هر مرحله نسخه‌ی قبلی یا جدید معتبر باقی بماند.

## NQ-09 — ABI, Runtime and Compatibility

### NQ-09.1 — ABI Layering
- Kernel Syscall ABI کوچک و Mechanism-oriented است؛ Execution/Process contract، IPC wire protocol و Runtime API لایه‌های جدا هستند.
- Internal Contractها ABI عمومی محسوب نمی‌شوند مگر مصرف‌کننده‌ی مستقل و نیاز Compatibility داشته باشند.
- Version negotiation در IPC/Service Protocol انجام می‌شود؛ Syscall ABI با Version/Size/Feature query کنترل می‌شود.
- **تصمیم:** minimal kernel ABI + versioned service protocols.
- **آزمون پذیرش:** سرویس ناسازگار پیش از تبادل ساختار ناسازگار رد شود.

### NQ-09.2 — Syscall Calling Convention
- روی x86_64 از ABI اختصاصی مستند و ثابت در نسخه‌ی آزمایشی استفاده می‌شود؛ Registerها و Clobberها در یک سند واحد تعریف می‌شوند.
- ساختارهای ورودی Size و Version دارند؛ Unknown flags رد می‌شوند مگر صریحاً Ignore-safe تعریف شده باشند.
- Error result از Success جداست و Partial Completion ساختار نتیجه‌ی مشخص دارد.
- **تصمیم:** register-based syscall ABI با versioned structs؛ جزئیات عددی در Syscall Contract.
- **آزمون پذیرش:** ABI conformance tests و fuzz pointer/size/alignment.

### NQ-09.3 — Userspace Runtime
- Runtime بومی مسئول startup، syscall wrapper، TLS، allocator، Thread bootstrap و Process termination است.
- چند Runtime می‌توانند روی Kernel ABI یکسان ساخته شوند.
- POSIX compatibility یک Runtime/Library Userspace است و Kernel را POSIX-shaped نمی‌کند.
- **تصمیم:** native Rust-first runtime first; alternative runtimes later.
- **آزمون پذیرش:** برنامه‌ی حداقلی بدون وابستگی به جزئیات داخلی Kernel اجرا شود.

### NQ-09.4 — Dynamic Linking
- Dynamic Linking برای First Vertical Slice لازم نیست؛ ابتدا Static Linking و Image Format ساده.
- در صورت افزودن، Loader/Linker در Userspace و با بررسی امضا/Hash/Relocation bounds.
- Library identity/version مستقل از Path است؛ Update کتابخانه روی Process فعال اثر ناگهانی ندارد.
- **تصمیم:** static-first; dynamic linker deferred until application ecosystem needs it.
- **آزمون پذیرش:** Loader malformed image را پیش از Map/Execute رد کند.

### NQ-09.5 — Compatibility Promise
- تا ABI stabilization هیچ Compatibility Promise عمومی وجود ندارد؛ فقط Versioned Developer Contract.
- پس از تثبیت، Kernel ABI و Service Protocolهای منتخب دارای Deprecation policy می‌شوند.
- Compatibility Layer مستقل و Userspace است؛ Windows API در هدف فعلی نیست و POSIX بعداً قابل بررسی است.
- **تصمیم:** no premature compatibility guarantee.
- **آزمون پذیرش:** API removal فقط پس از اعلام Deprecation و تست مهاجرت.

## NQ-10 — Security, Recovery and Product Quality

### NQ-10.1 — Threat Model Review
- Threat Model برای هر milestone بازبینی می‌شود و Assets، Attacker Capability، Trust Boundary، Assumptions و Non-goals را ثبت می‌کند.
- Physical attacker و compromised firmware در مدل جداگانه بررسی می‌شوند؛ تضمین‌هایی که سیستم بدون Secure Boot/TPM نمی‌تواند بدهد ادعا نمی‌شود.
- **تصمیم:** threat model versioned per release gate.
- **آزمون پذیرش:** هر P0 security invariant به تست یا rationale مستند وصل باشد.

### NQ-10.2 — Secure Boot and Supply Chain
- Release artifactها شامل Bootloader، Kernel، Boot Modules و Kernel Drivers باید امضا و قابل اعتبارسنجی باشند.
- Developer Build می‌تواند کلید محلی/حالت توسعه داشته باشد؛ وضعیت آن در Boot قابل مشاهده و غیرقابل اشتباه با Release است.
- Build provenance، dependency lock و artifact hash ثبت می‌شود؛ Key compromise نیازمند Revocation و Recovery Image است.
- **تصمیم:** Secure Boot برای GA هدف است، نه مانع توسعه‌ی QEMU اولیه.
- **آزمون پذیرش:** artifact دستکاری‌شده رد؛ کلید چرخانده‌شده با Recovery مسیر امن داشته باشد.

### NQ-10.3 — Audit and Privacy
- Audit رویدادهای اختیار، ورود/خروج Session، نصب/Update و رخدادهای امنیتی را ثبت می‌کند.
- محتویات پیام، صفحه‌ی حافظه، رمز، کلید و داده‌ی ورودی کاربر پیش‌فرض ممنوع‌اند.
- دسترسی و Export با Capability؛ Retention محدود و قابل تنظیم.
- **تصمیم:** metadata-only audit by default.
- **آزمون پذیرش:** Redaction test و Audit flood test.

### NQ-10.4 — Crash Recovery
- Kernel panic: توقف کنترل‌شده و dump حداقلی؛ Service crash: Supervisor restart با Backoff؛ Driver crash: Device Subsystem recovery؛ Device failure: DeviceLost/Quarantine.
- State پایدار فقط در Serviceهای مالک ذخیره می‌شود؛ Kernel state در Restart فرضاً قابل بازیابی نیست.
- Recovery loop محدود و گزارش‌پذیر است.
- **تصمیم:** recovery policy per failure class; no universal restart.
- **آزمون پذیرش:** Fault injection در هر Class و عدم اعطای Capability ضمنی در Recovery.

### NQ-10.5 — Resource Exhaustion
- هر Subsystem بودجه‌ی مستقل و Admission Control دارد؛ Kernel حدهای سخت و reserve کوچک را enforce می‌کند.
- Fairness در صف‌ها و سهمیه‌ی per-domain/client اعمال می‌شود.
- Emergency reserve فقط برای recovery/teardown/critical diagnostics است.
- **تصمیم:** local quotas + kernel safety ceilings; no global hierarchical quota.
- **آزمون پذیرش:** یک Domain نتواند ظرفیت حیاتی سایر Domainها یا مسیر teardown را مصرف کند.

### NQ-10.6 — Testability
- Invariantهای امنیتی و Lifecycle با Unit، Property، Model-based و Fault Injection پوشش داده می‌شوند.
- Raceهای حساس مثل Revoke/Use، Close/Lookup، Cancel/Completion و DMA teardown نیازمند deterministic test hooks هستند.
- CI باید no-unsafe boundaries، formatting/lint، host tests، QEMU boot و regression tests را پوشش دهد.
- **تصمیم:** هر P0 contract حداقل یک مثبت، یک منفی و یک fault-path test دارد.
- **آزمون پذیرش:** Contract بدون تست ردیابی‌شده قابل Merge نیست.

### NQ-10.7 — Desktop Acceptance
- Desktop acceptance شامل Boot، Login، Session، App launch، Window/Compositor، Input، Display، Audio، Network، Storage و Accessibility است.
- Demo اولیه به همه‌ی این‌ها نیاز ندارد؛ GA به حداقل تجربه‌ی پایدار، قابل بازیابی و امن نیاز دارد.
- **تصمیم:** staged acceptance: Kernel Slice → Developer Desktop → Desktop GA.
- **آزمون پذیرش:** هر milestone checklist مستقل و قابل تکرار داشته باشد.

## NQ-11 — Vertical Slice and Milestone Definition

### NQ-11.1 — Minimum End-to-End Slice
- First Slice: Boot → Kernel → Process/Domain/Thread → Capability → bounded IPC → یک User Service → Process/Service failure reporting.
- Device/Storage فیزیکی لازم نیست؛ ابتدا Virtual Resource/diagnostic service کافی است.
- **تصمیم:** capability-protected diagnostic service over bounded IPC؛ بدون Filesystem/Network/GUI.
- **آزمون پذیرش:** سرویس درخواست معتبر را پاسخ دهد و درخواست فاقد اختیار را رد کند.

### NQ-11.2 — Authority Demonstration
- تست‌ها باید Handle بدون Capability، Capability با Rights ناکافی، Domain اشتباه، Stale Handle و Revoke شده را رد کنند.
- Derivation فقط Rights محدودتر بسازد.
- **تصمیم:** Security-negative tests جزء Demo اجباری.
- **آزمون پذیرش:** هر Denial دارای Error مشخص و هیچ اثر جانبی نباشد.

### NQ-11.3 — Lifecycle Demonstration
- سناریو: Parent/Client خاتمه یابد، Resource دارای Lifecycle مستقل باقی بماند؛ Resource دیگر با DMA/Mapping نامعلوم Quarantine شود.
- Reclamation فقط پس از اثبات Quiescence.
- **تصمیم:** یک سناریوی Preserve و یک سناریوی Quarantine در Slice.
- **آزمون پذیرش:** هیچ Resource زودتر از موعد Reuse نشود.

### NQ-11.4 — IPC Demonstration
- دو Service/Domain از Channel bounded استفاده کنند؛ Queue full، Peer crash، Timeout و Cancel تست شوند.
- پیام کوچک Copy-based؛ Shared Memory خارج از حداقل Slice.
- **تصمیم:** asynchronous bounded IPC with explicit completion.
- **آزمون پذیرش:** نتیجه‌ی نهایی یکتا، Backpressure قابل مشاهده و PeerLost صریح.

### NQ-11.5 — Observability Demonstration
- هر Request یک Correlation ID دارد که از Submit تا Completion/Failure در Trace حفظ می‌شود.
- Trace شامل Identity opaque، Domain، Request State و Error Class است؛ نه Payload حساس.
- **تصمیم:** fixed-size trace ring و Userspace collector بعداً.
- **آزمون پذیرش:** سناریوی Failure از روی Trace قابل بازسازی باشد.

### NQ-11.6 — Release Gate
- Initial Boot: Boot contract، memory map، exception/interrupt و diagnostics.
- First Slice: authority، process/domain lifecycle، IPC، failure paths و tests.
- Developer Preview: storage، input/display پایه، service supervisor و recovery.
- GA: update trust، secure boot، security review، accessibility و compatibility policy.
- **تصمیم:** release gate مرحله‌ای؛ هیچ Feature سطح GA پیش‌نیاز Kernel Slice نیست.
- **آزمون پذیرش:** همه‌ی blockerهای هر gate بسته یا با ریسک پذیرفته‌شده‌ی صریح مستند شوند.

## NQ-12 — تصمیم‌گیری و مدیریت پیچیدگی

### NQ-12.1 — ADR Threshold
- ADR برای تصمیمی لازم است که چند Subsystem را تحت تأثیر قرار دهد، مرز اعتماد/اختیار را تغییر دهد، ABI عمومی بسازد یا هزینه‌ی برگشت بالا داشته باشد.
- جزئیات یک Subsystem در Contract/Design Note ثبت می‌شود.
- ADR تکراری ممنوع؛ ابتدا Decision Index بررسی می‌شود.
- **تصمیم:** ADR برای تصمیم معماری/غیرقابل‌برگشت؛ Design Note برای جزئیات محلی.
- **آزمون پذیرش:** هر سند تصمیم دارای rationale، alternatives، consequences و status باشد.

### NQ-12.2 — Contract Ownership
- هر Contract یک Owner Subsystem و یک Reviewer معماری دارد.
- تغییر ناسازگار نیازمند Version Bump یا Migration Plan است.
- Contract Owner مسئول Tests و Traceability است؛ Architecture Review مسئول سازگاری میان Subsystemها.
- **تصمیم:** single accountable owner per contract.
- **آزمون پذیرش:** Contract بدون Owner یا test mapping پذیرفته نشود.

### NQ-12.3 — Complexity Budget
- Global Manager، Universal Object، generic framework یا registry فقط با چند Use Case مستقل و شواهد هزینه‌ی تکرار مجاز است.
- هر Abstraction باید هزینه‌ی Runtime، حافظه، پیچیدگی Failure و مسیر حذف داشته باشد.
- **تصمیم:** local-first; abstraction only after repeated demonstrated need.
- **آزمون پذیرش:** Design Review گزینه‌ی ساده‌تر را مستنداً رد کرده باشد.

### NQ-12.4 — Design-to-Test Traceability
- هر Invariant شناسه‌ی پایدار می‌گیرد و به Contract، Test و در صورت لزوم CI Gate متصل می‌شود.
- P0ها باید Unit/Property و حداقل یک Integration/Fault test داشته باشند.
- Test فقط مسیر موفق کافی نیست؛ denial و failure path نیز لازم‌اند.
- **تصمیم:** invariant-to-test matrix اجباری برای P0.
- **آزمون پذیرش:** هر invariant بدون Test یا دلیل Deferred در Review مسدود شود.

### NQ-12.5 — Decision Freeze
- پیش از Kernel Core Freeze: Boot Contract، memory safety/reclamation، capability/handle، syscall entry/exit، interrupt safety و single-core scheduler contracts.
- تا First Vertical Slice باز می‌مانند: Service protocolها، Runtime ergonomics، Storage format و Desktop service boundaries.
- تا GA قابل تغییرند: Compatibility Layer، UX policy و optional device/service features؛ با حفظ ABI/ADR discipline.
- **تصمیم:** freeze بر اساس قرارداد و ریسک، نه بر اساس کامل شدن تمام Featureها.
- **آزمون پذیرش:** Freeze checklist و Change Request برای هر تغییر پس از Freeze.

## جمع‌بندی تصمیم‌های NQ

1. Handle Table و Capability Space در سطح Execution Domain باقی می‌مانند؛ Handle محلی و غیرمجازکننده است.
2. Process/Domain creation و Thread startup با Publish/Commit کنترل‌شده انجام می‌شود.
3. Reclamation چندمرحله‌ای و نوع‌محور است؛ Unknown هرگز Safe تلقی نمی‌شود.
4. IPC bounded و async-first است؛ ordering و cancellation در Scope مشخص تعریف می‌شوند.
5. Driverها User Mode preferred؛ Device Reset، Driver Restart و Resource Reclamation مستقل‌اند.
6. Kernel ABI کوچک و آزمایشی؛ Runtime و Service Protocolها مستقل و نسخه‌دار.
7. First Vertical Slice روی Virtual Resource و Diagnostic Service متمرکز است.
8. هیچ Global Object Manager، Lifecycle Manager، Quota Manager یا Registry اجباری اضافه نمی‌شود.
9. این تصمیم‌ها نیازمند تبدیل به Contract/Design Note هستند؛ شماره ADR جدید فقط برای تغییر معماری چندبخشی یا تصمیم پرهزینه‌ی برگشت انتخاب می‌شود.
