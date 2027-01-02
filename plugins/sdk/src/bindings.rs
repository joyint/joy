// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Generated from the interfaces in `wit/`.

#![allow(missing_docs, clippy::all)]

wit_bindgen::generate!({
    path: "wit",
    inline: "
        package joy:sdk;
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
    generate_all,
});

pub mod plugin {
    wit_bindgen::generate!({
        path: "wit",
        inline: "
            package joy:sdk;
            world plugin-part { export joy:plugin/plugin@1.0.0; }
        ",
        with: { "joy:types/types@1.0.0": super::joy::types::types },
        export_macro_name: "export_plugin",
        pub_export_macro: true,
        default_bindings_module: "::joy_plugin_sdk::bindings::plugin",
    });
}

pub mod remote {
    wit_bindgen::generate!({
        path: "wit",
        inline: "
            package joy:sdk;
            world remote-part { export joy:remote/remote@1.0.0; }
        ",
        with: { "joy:types/types@1.0.0": super::joy::types::types },
        export_macro_name: "export_remote",
        pub_export_macro: true,
        default_bindings_module: "::joy_plugin_sdk::bindings::remote",
    });
}

pub mod repositories {
    wit_bindgen::generate!({
        path: "wit",
        inline: "
            package joy:sdk;
            world repositories-part { export joy:repositories/repositories@1.0.0; }
        ",
        with: { "joy:types/types@1.0.0": super::joy::types::types },
        export_macro_name: "export_repositories",
        pub_export_macro: true,
        default_bindings_module: "::joy_plugin_sdk::bindings::repositories",
    });
}

pub mod wake {
    wit_bindgen::generate!({
        path: "wit",
        inline: "
            package joy:sdk;
            world wake-part { export joy:wake/wake@1.0.0; }
        ",
        with: { "joy:types/types@1.0.0": super::joy::types::types },
        export_macro_name: "export_wake",
        pub_export_macro: true,
        default_bindings_module: "::joy_plugin_sdk::bindings::wake",
    });
}

pub mod state {
    wit_bindgen::generate!({
        path: "wit",
        inline: "
            package joy:sdk;
            world state-part { export joy:state/state@1.0.0; }
        ",
        with: { "joy:types/types@1.0.0": super::joy::types::types },
        export_macro_name: "export_state",
        pub_export_macro: true,
        default_bindings_module: "::joy_plugin_sdk::bindings::state",
    });
}
