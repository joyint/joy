// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Rust types and calls for the interfaces in `wit/`.

/// What joy offers.
pub mod offered {
    wasmtime::component::bindgen!({
        path: "wit",
        inline: "
            package joy:host;
            world offered {
                import joy:types/types@1.0.0;
                import joy:context/context@1.0.0;
                import joy:project/project@1.0.0;
                import joy:config/config@1.0.0;
                import joy:storage/storage@1.0.0;
                import joy:secrets/secrets@1.0.0;
                import joy:ui/ui@1.0.0;
                import joy:exec/exec@1.0.0;
            }
        ",
        imports: { default: async },
    });
}

/// What every plugin implements.
pub mod plugin {
    wasmtime::component::bindgen!({
        path: "wit",
        inline: "
            package joy:host;
            world plugin { export joy:plugin/plugin@1.0.0; }
        ",
        exports: { default: async },
        with: { "joy:types/types@1.0.0": super::offered::joy::types::types },
    });
    pub use exports::joy::plugin::plugin::*;
}

pub mod remote {
    wasmtime::component::bindgen!({
        path: "wit",
        inline: "
            package joy:host;
            world remote { export joy:remote/remote@1.0.0; }
        ",
        exports: { default: async },
        with: { "joy:types/types@1.0.0": super::offered::joy::types::types },
    });
    pub use exports::joy::remote::remote::*;
}

pub mod repositories {
    wasmtime::component::bindgen!({
        path: "wit",
        inline: "
            package joy:host;
            world repositories { export joy:repositories/repositories@1.0.0; }
        ",
        exports: { default: async },
        with: { "joy:types/types@1.0.0": super::offered::joy::types::types },
    });
    pub use exports::joy::repositories::repositories::*;
}

pub mod wake {
    wasmtime::component::bindgen!({
        path: "wit",
        inline: "
            package joy:host;
            world wake { export joy:wake/wake@1.0.0; }
        ",
        exports: { default: async },
        with: { "joy:types/types@1.0.0": super::offered::joy::types::types },
    });
}

pub mod state {
    wasmtime::component::bindgen!({
        path: "wit",
        inline: "
            package joy:host;
            world state { export joy:state/state@1.0.0; }
        ",
        exports: { default: async },
        with: { "joy:types/types@1.0.0": super::offered::joy::types::types },
    });
    pub use exports::joy::state::state::*;
}
