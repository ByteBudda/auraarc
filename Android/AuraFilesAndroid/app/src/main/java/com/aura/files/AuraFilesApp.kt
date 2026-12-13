package com.aura.files

import android.app.Application
import com.aura.files.nativecore.AuraRepository
import com.aura.files.ui.i18n.AuraI18n

class AuraFilesApp : Application() {
    lateinit var repository: AuraRepository
        private set

    override fun onCreate() {
        super.onCreate()
        AuraI18n.init(this)
        repository = AuraRepository(filesDir.absolutePath)
    }
}
