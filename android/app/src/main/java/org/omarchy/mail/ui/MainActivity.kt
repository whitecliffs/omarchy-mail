package org.omarchy.mail.ui

import android.Manifest
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.viewModels
import androidx.compose.runtime.Composable

class MainActivity : ComponentActivity() {
    private val model: AppViewModel by viewModels()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        if (Build.VERSION.SDK_INT >= 33) {
            registerForActivityResult(ActivityResultContracts.RequestPermission()) {}.launch(Manifest.permission.POST_NOTIFICATIONS)
        }
        handle(intent)
        setContent { OmarchyTheme { Root(model) } }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        handle(intent)
    }

    /** mailto: links open a composer. */
    private fun handle(intent: Intent?) {
        val uri: Uri = intent?.data?.takeIf { it.scheme == "mailto" } ?: return
        val raw = uri.toString().removePrefix("mailto:")
        val to = Uri.decode(raw.substringBefore('?'))
        val query = Uri.parse("mailto:x?" + raw.substringAfter('?', ""))
        model.open(Screen.Compose(ComposeRequest.Prefill(null, to = listOfNotNull(to.ifBlank { null }, query.getQueryParameter("to")).joinToString(", "),
            cc = query.getQueryParameter("cc").orEmpty(), subject = query.getQueryParameter("subject").orEmpty(),
            body = query.getQueryParameter("body").orEmpty())))
    }
}

@Composable
fun Root(model: AppViewModel) {
    BackHandler(enabled = model.stack.size > 1) { model.back() }
    when (val screen = model.screen) {
        Screen.Mailbox -> MailboxScreen(model)
        is Screen.Reader -> ReaderScreen(model, screen.message)
        is Screen.Compose -> ComposeScreen(model, screen.request)
        Screen.Settings -> SettingsScreen(model)
        is Screen.AccountEditor -> AccountEditorScreen(model, screen.account)
        is Screen.Planner -> PlannerScreen(model, screen.newEvent)
    }
}
