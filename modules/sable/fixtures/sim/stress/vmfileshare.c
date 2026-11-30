// WebKit wraps its compiled content rules in a read-only named entry.
// Exercise a private file shorter than a guest page and a nonzero data offset.
#include <assert.h>
#include <fcntl.h>
#include <limits.h>
#include <mach/mach.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <unistd.h>

int main(void) {
    const char *tmp = getenv("TMPDIR");
    char name[PATH_MAX];
    int n = snprintf(name, sizeof(name), "%s/sable-vmfileshare-XXXXXX", tmp ? tmp : "/tmp");
    assert(n > 0 && (size_t)n < sizeof(name));
    int writer = mkstemp(name);
    assert(writer >= 0);
    int reader = open(name, O_RDONLY);
    assert(reader >= 0 && unlink(name) == 0);
    const size_t offset = 127, length = 2190;
    assert(ftruncate(writer, length) == 0);
    assert(pwrite(writer, "A", 1, offset) == 1);
    char *source = mmap(NULL, length, PROT_READ, MAP_PRIVATE, reader, 0);
    assert(source != MAP_FAILED);
    close(reader);

    mach_port_t task = mach_task_self(), entry = MACH_PORT_NULL;
    memory_object_size_t size = length - offset;
    vm_prot_t permission = VM_PROT_READ | VM_PROT_IS_MASK | MAP_MEM_VM_SHARE | MAP_MEM_USE_DATA_ADDR;
    assert(mach_make_memory_entry_64(task, &size, (uintptr_t)(source + offset),
                                    permission, &entry, MACH_PORT_NULL) == KERN_SUCCESS);
    assert(size == vm_page_size - offset);
    vm_address_t view = 0;
    assert(vm_map(task, &view, length - offset, 0, VM_FLAGS_ANYWHERE | VM_FLAGS_RETURN_DATA_ADDR,
                  entry, 0, FALSE, VM_PROT_READ, VM_PROT_READ, VM_INHERIT_NONE) == KERN_SUCCESS);
    assert(view % vm_page_size == offset);
    volatile char *alias = (volatile char *)view;
    assert(*alias == 'A');
    assert(pwrite(writer, "B", 1, offset) == 1);
    assert(*alias == 'A' && source[offset] == 'A');
    assert(mprotect(source, length, PROT_READ | PROT_WRITE) == 0);
    source[offset] = 'C';
    assert(*alias == 'C');
    assert(munmap(source, length) == 0);
    assert(mach_port_deallocate(task, entry) == KERN_SUCCESS);
    close(writer);
    assert(*alias == 'C');
    assert(mprotect((void *)(view - offset), vm_page_size, PROT_READ | PROT_WRITE) != 0);
    assert(vm_deallocate(task, view - offset, vm_page_size) == KERN_SUCCESS);
    // WebKit's user scripts use a writable purgable allocation and hand
    // readers a read-only view. The writer keeps its original protection.
    vm_address_t buffer = 0;
    assert(vm_allocate(task, &buffer, 2 * vm_page_size, VM_FLAGS_ANYWHERE | VM_FLAGS_PURGABLE) == KERN_SUCCESS);
    volatile char *producer = (volatile char *)buffer;
    producer[vm_page_size] = 'X';
    size = 2 * vm_page_size;
    assert(mach_make_memory_entry_64(task, &size, buffer, permission, &entry, MACH_PORT_NULL) == KERN_SUCCESS);
    view = 0;
    assert(vm_map(task, &view, vm_page_size, 0, VM_FLAGS_ANYWHERE, entry, vm_page_size,
                  FALSE, VM_PROT_READ, VM_PROT_READ, VM_INHERIT_NONE) == KERN_SUCCESS);
    alias = (volatile char *)view;
    assert(*alias == 'X');
    producer[vm_page_size] = 'Y';
    assert(*alias == 'Y');
    assert(vm_deallocate(task, buffer, size) == KERN_SUCCESS);
    assert(mach_port_deallocate(task, entry) == KERN_SUCCESS);
    assert(*alias == 'Y');
    assert(mprotect((void *)view, vm_page_size, PROT_READ | PROT_WRITE) != 0);
    assert(vm_deallocate(task, view, vm_page_size) == KERN_SUCCESS);
    puts("vmfileshare ok");
}
