use laravel::mail::{Mailable, Message};

#[derive(Debug, Clone)]
pub struct EmailOtpMailable {
    pub code: String,
    pub expires_in_minutes: i64,
}

impl Mailable for EmailOtpMailable {
    fn build(&self) -> laravel::Result<Message> {
        Ok(Message::new()
            .subject("Your Books sign-in code")
            .text(format!(
                "Your one-time sign-in code is: {}\n\nThis code expires in {} minutes and can only be used once.",
                self.code, self.expires_in_minutes
            ))
            .tag("category", "auth_otp"))
    }
}

#[derive(Debug, Clone)]
pub struct WorkspaceInvitationMailable {
    pub workspace_name: String,
    pub role: String,
    pub token: String,
    pub accept_url: String,
}

impl Mailable for WorkspaceInvitationMailable {
    fn build(&self) -> laravel::Result<Message> {
        Ok(Message::new()
            .subject(format!("You're invited to join {}", self.workspace_name))
            .text(format!(
                "You have been invited to join {} as {}.\n\nAccept your invitation: {}",
                self.workspace_name, self.role, self.accept_url
            ))
            .tag("category", "workspace_invitation"))
    }
}
