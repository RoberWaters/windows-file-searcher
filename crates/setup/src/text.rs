//! Dialog texts.

pub struct Text {
    pub install: &'static str,
    pub update: &'static str,
    pub install_text: &'static str,
    pub do_install: &'static str,
    pub do_update: &'static str,
    pub start: &'static str,
    pub installing: &'static str,
    pub installed: &'static str,
    pub installed_text: &'static str,
    pub open: &'static str,
    pub uninstall: &'static str,
    pub uninstall_text: &'static str,
    pub do_uninstall: &'static str,
    pub forget: &'static str,
    pub uninstalling: &'static str,
    pub uninstalled: &'static str,
    pub kept_text: &'static str,
    pub gone_text: &'static str,
    pub left_over: &'static str,
    pub failed: &'static str,
    pub cancel: &'static str,
    pub close: &'static str,
}

pub const ES: Text = Text {
    install: "¿Instalar Buscador?",
    update: "¿Actualizar Buscador?",
    install_text: "Encuentra archivos y aplicaciones mientras escribes.\n\n\
        Windows pedirá permiso de administrador para el servicio que lee los nombres \
        de los archivos. No se conecta a internet ni cambia la búsqueda de Windows, y \
        se desinstala desde Configuración.",
    do_install: "Instalar",
    do_update: "Actualizar",
    start: "Abrir al iniciar sesión",
    installing: "Instalando…",
    installed: "Buscador está listo",
    installed_text: "Pulsa Alt+Espacio para buscar.",
    open: "Abrir",
    uninstall: "¿Desinstalar Buscador?",
    uninstall_text: "Se quitarán el programa, su servicio y el índice de nombres. Tus \
        archivos no se tocan.",
    do_uninstall: "Desinstalar",
    forget: "Borrar también mis ajustes, el historial y el texto guardado de mis documentos",
    uninstalling: "Desinstalando…",
    uninstalled: "Buscador se ha desinstalado",
    kept_text: "Tus ajustes siguen en tu carpeta de usuario, por si lo vuelves a instalar.",
    gone_text: "También se han borrado tus ajustes, el historial y el texto guardado.",
    left_over: "El programa ya no funciona, pero no se ha podido borrar esta carpeta:",
    failed: "No se ha podido terminar",
    cancel: "Cancelar",
    close: "Cerrar",
};

pub const EN: Text = Text {
    install: "Install Buscador?",
    update: "Update Buscador?",
    install_text: "Finds files and apps as you type.\n\n\
        Windows will ask for administrator permission for the service that reads file \
        names. It doesn’t connect to the internet or change Windows Search, and you can \
        uninstall it from Settings.",
    do_install: "Install",
    do_update: "Update",
    start: "Open when I sign in",
    installing: "Installing…",
    installed: "Buscador is ready",
    installed_text: "Press Alt+Space to search.",
    open: "Open",
    uninstall: "Uninstall Buscador?",
    uninstall_text: "This removes the app, its service and the index of file names. Your \
        files aren’t touched.",
    do_uninstall: "Uninstall",
    forget: "Also delete my settings, history and the saved text of my documents",
    uninstalling: "Uninstalling…",
    uninstalled: "Buscador has been uninstalled",
    kept_text: "Your settings are still in your user folder, in case you install it again.",
    gone_text: "Your settings, history and saved text have been deleted too.",
    left_over: "The app no longer runs, but this folder couldn’t be deleted:",
    failed: "Couldn’t finish",
    cancel: "Cancel",
    close: "Close",
};
