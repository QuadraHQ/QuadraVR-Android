use std::sync::Mutex;

const THUNK_SIZE: usize = 32;
const MOV_RDI_IMM64: [u8; 2] = [0x48, 0xbf];
const MOV_RAX_IMM64: [u8; 2] = [0x48, 0xb8];
const JMP_RAX: [u8; 2] = [0xff, 0xe0];
const CHUNK: usize = 1 << 20;

struct Pool {
    cursor: usize,
    end: usize,
}

static POOL: Mutex<Pool> = Mutex::new(Pool { cursor: 0, end: 0 });

pub fn thunk(handler: usize, arg: usize) -> usize {
    let mut pool = POOL.lock().unwrap();
    if pool.cursor + THUNK_SIZE > pool.end {
        let mem = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                CHUNK,
                libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        assert!(mem != libc::MAP_FAILED, "mapping thunk memory");
        pool.cursor = mem as usize;
        pool.end = pool.cursor + CHUNK;
    }
    let at = pool.cursor;
    pool.cursor += THUNK_SIZE;
    let mut code = [0xccu8; THUNK_SIZE];
    code[0..2].copy_from_slice(&MOV_RDI_IMM64);
    code[2..10].copy_from_slice(&(arg as u64).to_le_bytes());
    code[10..12].copy_from_slice(&MOV_RAX_IMM64);
    code[12..20].copy_from_slice(&(handler as u64).to_le_bytes());
    code[20..22].copy_from_slice(&JMP_RAX);
    unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), at as *mut u8, THUNK_SIZE) };
    at
}
