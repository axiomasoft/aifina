// Canonical ABI fixture for the country-tax-pack WIT. No system libraries or WASI.
// clang --target=wasm32 -Oz -nostdlib -Wl,--no-entry,--strip-all,--export-memory -o return.wasm return.c
typedef unsigned word;
typedef struct { const char *ptr; word len; } string;
#define EXPORT(name) __attribute__((export_name(name)))
#define STREAM "aifina:tax/streaming@1.0.0#"

extern char __heap_base;
static word cursor;
EXPORT("cabi_realloc") word allocate(word old, word len, word alignment, word requested) {
    if (!cursor) cursor = (word)&__heap_base;
    word result = (cursor + alignment - 1) & ~(alignment - 1);
    cursor = result + requested;
    if (cursor < result || cursor > __builtin_wasm_memory_size(0) * 65536) __builtin_trap();
    for (word i = 0; i < len && i < requested; i++) ((char*)result)[i] = ((char*)old)[i];
    return result;
}
__attribute__((import_module("[export]aifina:tax/streaming@1.0.0"),import_name("[resource-new]stream-compiler")))
extern word new_handle(word representation);

static word empty_result[7];
static const char empty_xml[] = "<return/>";
static char totals_xml[80];
typedef struct {string name; long long minor;} box;
static string totals(const box *boxes, word count) {
    if (!count) return (string){empty_xml,sizeof(empty_xml)-1};
    long long value = boxes[0].minor;
    unsigned long long mag = value < 0 ? 0ULL-(unsigned long long)value : (unsigned long long)value;
    char digits[24]; word n=0, len=0;
    do {digits[n++]=(char)('0'+mag%10); mag/=10;} while (mag);
    const char open[]="<return>", close[]="</return>";
    for (word i=0;i<sizeof(open)-1;i++) totals_xml[len++]=open[i];
    if(value<0) totals_xml[len++]='-';
    while(n) totals_xml[len++]=digits[--n];
    for (word i=0;i<sizeof(close)-1;i++) totals_xml[len++]=close[i];
    return (string){totals_xml,len};
}
static struct {string name; signed char sign;} difference_tag={{"difference",10},1};
static struct {
    string kind; signed char sign; long long base,tax;
    struct {word present;string value;} account;
    struct {void *ptr;word len;} tags; string metadata;
} difference={{"BOOK_TAX_DIFF_TEMP",18},1,43,0,{1,{"2100",4}},{&difference_tag,1},{"{}",2}};
static struct {word error;void* ptr;word count;} differences={0,&difference,1};

static struct { word error; string form, version, encoding, payload, boxes; } artifact;
static struct { word error; string payload; } chunk;

EXPORT("run-period-procedure") void *run(const char* code,word n,word batch,word count) {
    if(n==10 && code[0]=='d') return &differences;
    return empty_result;
}
EXPORT("compile-return") void *compile(const char* form,word fn,const char* version,word vn,word period,word pn,word boxes,word bn,word batch,word sn) {
    artifact.form=(string){form,fn}; artifact.version=(string){version,vn};
    artifact.encoding=(string){"utf-8",5}; artifact.payload=totals((box*)boxes,bn);
    return &artifact;
}
EXPORT(STREAM "[constructor]stream-compiler") word begin(word a,word b,word c,word d,word e,word f,word g,word h,word i,word j) {chunk.payload=totals((box*)i,j); return new_handle(1);}
EXPORT(STREAM "[method]stream-compiler.push-chunk") void *push(word self,word section,word sn,word batch,word n) {return empty_result;}
EXPORT(STREAM "[method]stream-compiler.finish") void *finish(word self) {return &chunk;}
EXPORT(STREAM "[dtor]stream-compiler") void dispose(word representation) {(void)representation;}
