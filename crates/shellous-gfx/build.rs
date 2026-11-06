use gl_generator::{Api, Fallbacks, Profile, Registry, StructGenerator};
use std::{env, fs::File, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let mut file = File::create(out.join("gles_bindings.rs")).unwrap();

    // GLES 3.0 is generated under Api::Gles2 with version (3, 0).
    // StructGenerator gives you a `Gles` struct of function pointers
    // loaded through eglGetProcAddress: no globals, which is what you want
    // for a context-owned renderer.
    Registry::new(Api::Gles2, (3, 0), Profile::Core, Fallbacks::None, [])
        .write_bindings(StructGenerator, &mut file)
        .unwrap();
}
